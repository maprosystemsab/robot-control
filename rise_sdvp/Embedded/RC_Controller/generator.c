/*
	Elverk med fjärrstart (RobAnt, firmware 30.27, laddning i batteriström från 30.29,
	förluster och reglering mot uppmätt batteriström från 30.31, tidsöverslag, spänningsvakt,
	stoppvakt och mjuk laddström från 30.32)

	Honda GX200 med en Goldenmotor HPM 5 kW direkt på vevaxeln (1:1), driven av en
	VESC Labs Maxim+ 150 V. Allt går över CAN:
	  - veva:   CAN_PACKET_SET_CURRENT        (standard-VESC, ingen kod i Maxim+)
	  - ladda:  CAN_PACKET_SET_CURRENT_BRAKE  (Goldenmotorn bromsar = generator)
	  - varv/ström läses ur VESC:ens statusmeddelanden (STATUS 1 och 5 måste vara på;
	    STATUS 4 = batteriström behövs bara för den fina regleringen av laddströmmen)
	  - stoppkabeln: eget standard-ID GEN_CAN_SID var 100:e ms, [0x47 'G'][1 = får gå,
	    0 = jorda][generator-ID]. En LispBM-snutt på Maxim+ (generator_maxim.lisp) styr
	    +12VA (pin 17) som drar ett relä vars NC-kontakt annars jordar Hondans
	    stoppkabel; reläet släpper (= jordar) även om
	    meddelandena slutar komma (styrkortet dött, CAN-kabeln av).

	Förlopp (generator_start):
	  AV -> VEVAR (stoppkabeln släppt, vevström rampas upp)
	     -> varvet över `startvarv`  -> KOLLAR (strömmen 0: går Hondan själv?)
	        -> varvet håller över `gaarvarv` -> LADDAR (laddström till batteriet rampas upp till `ladd`;
           bromsströmmen i motorn = ladd / (duty · verk), högst `laddmax`; hörs Maxim+
           batteriström (STATUS 4) rättas den långsamt mot uppmätt ström, högst ±GEN_KORR_MAX_A)
	        -> annars PAUS och nytt försök, högst `forsok` gånger -> FEL
	  LADDAR -> stopp / batteriet fullt / tjuvstopp / övervarv -> STOPPAR -> AV (eller FEL)

	Säkerhet:
	  - stoppkabeln är jordad i alla lägen utom VEVAR/KOLLAR/PAUS/LADDAR;
	  - ingen status från Maxim+ på 0,5 s under drift -> FEL (stoppkabeln jordas);
	  - 30.32: batterispänningen (STATUS 5) måste vara färsk (0,5 s) och rimlig (40-58 V) för
	    start och under drift, annars släpps motorn och FEL `spanning`;
	  - 30.32: varje fel släpper motorn direkt (förut hölls senaste strömmen tills Maxim+ timeout 1 s);
	  - 30.32: går Hondan fortfarande (> GEN_STANNAR_VARV) 6 s efter stopp/fel -> FEL `stannar inte`;
	  - 30.32: laddströmmen ändras högst GEN_LADD_UPP_A_S upp / GEN_LADD_NED_A_S ned (A/s), så att
	    nedtrappningen inte pendlar mot batteriets inre resistans och `gen hoppa` rampar;
	  - nödstopp (generator_nodstopp) -> direkt FEL;
	  - inga förarkommandon på `tapp` sekunder -> stopp (0 = av; automatiken undantagen);
	  - drivningens duty begränsas till `tak` medan elverket startar och går.

	Inställningarna ändras live med terminalkommandot `gen` och nollställs vid omstart
	(som `diff`). Standardvärdena står nedan.
 */

#include "generator.h"

#include <math.h>
#include <stdio.h>
#include <string.h>
#include "ch.h"
#include "hal.h"
#include "conf_general.h"
#include "datatypes.h"
#include "commands.h"
#include "comm_can.h"
#include "buffer.h"
#include "terminal.h"
#include "timeout.h"
#include "nodstopp_di.h"

#ifndef GEN_VESC_ID
#define GEN_VESC_ID				105		// Maxim+:s CAN-ID (FMV .13: 105, avläst 18/11)
#endif
#define GEN_CAN_SID				0x05E	// stoppkabel-meddelandet (ledigt standard-ID)
#define GEN_PERIOD_MS			20
#define GEN_SID_PERIOD_MS		100
#define GEN_STATUS_PERIOD_MS	1000
#define GEN_CAN_TYST_MS			500
#define GEN_VIN_MIN_V			40.0f	// 30.32: rimlig batterispänning (16S LiFePO4: 2,5-3,6 V/cell)
#define GEN_VIN_MAX_V			58.0f
#define GEN_STANNA_S			6.0f	// 30.32: så länge efter stopp/fel ska Hondan ha stannat
#define GEN_STANNAR_VARV		500.0f	// 30.32: över detta efter GEN_STANNA_S = stannar inte
// 30.32: laddströmmens ändringstakt (A/s in i batteriet). Batteriets inre resistans är ca
// 60-70 mΩ (prov 18/11), alltså ca 2 V vid 35 A: utan begränsning pendlade nedtrappningen
// (slingförstärkning ca 4) och `gen hoppa` gav ett hopp på ca 2 V = falskt överspänningsfel.
#define GEN_LADD_UPP_A_S		2.0f
#define GEN_LADD_NED_A_S		5.0f

#if (CH_CFG_ST_FREQUENCY % 1000) != 0
#error "ms_sedan() kräver en systick som är en multipel av 1 kHz"
#endif

// Inställningar (gen ...)
static int   m_id = GEN_VESC_ID;
static float m_polpar = 4.0f;		// Goldenmotorns polpar: ERPM / polpar = varv/min (kontrollera i VESC Tool)
static float m_riktning = 1.0f;		// vevriktning, byt med `gen riktning -1`
static float m_vev_a = 80.0f;		// vevström (A); 50 A orkade inte över kompressionen (prov 18/11)
static float m_vev_ramp_s = 0.3f;	// upp till vevströmmen
static float m_vev_tid_s = 3.0f;	// längsta vevning per försök
static int   m_forsok = 3;
static float m_paus_s = 3.0f;		// mellan försöken
static float m_startvarv = 1600.0f;	// varv/min: släpp vevningen och kolla (vevningen själv når ca 1100)
static float m_gaarvarv = 1300.0f;	// varv/min som Hondan måste hålla själv
static float m_kolla_s = 0.8f;
static float m_ladd_a = 30.0f;		// laddström IN I BATTERIET (A). 31.2: 30 A (förut 35): provet 25/11 gav 29,8 A, 1,57 kW stadigt med kall motor och FET; 35 A provades aldrig klart (Jonte 27/11: tidsvinsten är liten)
// Verkningsgrad motor + Maxim+ vid bromsning: batteriström = motorström · duty · verk.
// Prov 18/11 (FMV .13): inställt 10/20/30/35 A gav 8,7/17,4/26,1/30,4 A in i batteriet = 0,87.
static float m_verk = 0.87f;
// Långsam rättning mot uppmätt batteriström (Maxim+ STATUS 4), läggs på önskad laddström.
static float m_ladd_korr_a = 0.0f;
#define GEN_KORR_KI			0.2f	// A per sekund och A fel (ca 5 s tidskonstant)
#define GEN_KORR_MAX_A		8.0f	// rättningen får högst flytta så här mycket (fel givare ska inte skena)
static float m_laddmax_a = 70.0f;	// högsta bromsström i motorn (Maxim+ l_in_current_min är -60 A)
#define GEN_LADD_MIN_DUTY	0.3f	// skydd mot division med ~0 när varvet faller
#define GEN_VIN_HOPP_V		2.0f	// spänningen stiger mer än så mellan två varv i loopen: batteriet borta
#define GEN_TRAPPA_MIN		0.15f	// minsta andel av laddströmmen i nedtrappningen (så att `full` nås)
static float m_ladd_ramp_s = 3.0f;
// Varmladdning: Hondans avgaser går (vintertid, flexslangen flyttad) genom en ljuddämpare
// under batterierna. Börja därför med låg laddström medan batterierna värms – LiFePO4 tål
// inte full laddning under 0 °C. Ingen batterigivare finns, så det styrs på tid.
// `gen varmtid 0` stänger av (sommar).
static float m_varm_vila_min = 5.0f;	// minuter utan laddning efter start: Hondan värmer batterierna (0 = av)
static float m_varm_min = 5.0f;	// sedan minuter med låg ström (0 = av)
static volatile bool m_hoppa_varm = false;	// föraren hoppade över uppvärmningen (gäller till nästa start)
static float m_varm_a = 5.0f;		// laddström under varmladdningen
#define GEN_VARM_RAMP_S		60.0f	// sedan upp till `ladd` på en minut
static float m_stoppvarv = 800.0f;	// under detta i 1 s under laddning = tjuvstopp
static float m_maxvarv = 4200.0f;	// GX200 är regulerad till ca 3600
static float m_tak = 0.75f;			// drivningens duty-faktor medan elverket är igång. 31.2: 0,75 (förut 0,5), höjt när laddströmmen sänktes till 30 A
// 31.3: 54,2 V (förut 53,6). Laddproven 1/12 och 2/12 på FMV 1: under 30 A laddning ligger batteriet på 53,6-53,7 V
// redan vid ca 20-30 % (inre resistans + kablar), så med 53,6 V styrde nedtrappningen hela laddningen (30 A i 3 min,
// sedan fallande mot 16-20 A). 54,2 V = 13,55 V/batteri, långt under batteriernas BMS-gräns 14,6 V och under
// maxspanning 55 V; balansen var stabil hela provet. Höj inte vidare utan att följa balansen (Jonte 2/12).
static float m_full_v = 54.2f;		// stoppa laddningen över denna spänning (0 = av); 4 × 12 V LiFePO4 i serie
// Laddströmmen trappas ned linjärt de sista V före `full`. 30.32 satte 1,0 V (förut 0,6) eftersom nedtrappningen
// pendlade mot batteriets inre resistans; sedan 30.32 dämpar ändringstakten ovan det (host_test/generator TEST 20
// provar både 1,0 och 0,6 V). 31.3: åter 0,6 V, annars börjar nedtrappningen redan där batteriet ligger under laddning.
static float m_trappa_v = 0.6f;
static float m_maxspanning_v = 55.0f;	// över detta: släpp bromsen direkt och fel (batteriet bortkopplat?)
static float m_vin_forra = 0.0f;		// för spänningshoppet
static float m_start_v = 49.5f;		// automatiken: starta under denna spänning (0 = av); 4 × 12 V LiFePO4 ≈ 20 %
#define GEN_AUTO_LAG_MS		30000	// spänningen ska ha legat under startspanning så här länge (inte en spik vid gaspådrag)
static float m_tapp_s = 120.0f;		// stoppa efter så lång tid utan förarkommandon (0 = av)

static volatile GEN_LAGE m_lage = GEN_AV;
static volatile GEN_FEL m_fel = GEN_FEL_INGET;
static volatile bool m_vill_start = false;
static volatile bool m_vill_stopp = false;
static volatile bool m_auto = false;
static volatile bool m_vill_nodstopp = false;
// Båda nödstoppen (Car_Clients GPIO och MP101:s DI1) anropar generator_nodstopp var
// 200:e ms så länge knappen är intryckt. Start och automatik vägras tills det varit
// tyst i GEN_NODSTOPP_SPARR_MS, oavsett om de kommer från RCS, terminalen eller tråden.
#define GEN_NODSTOPP_SPARR_MS	1000
static volatile systime_t m_nodstopp_tid = 0;
static volatile bool m_nodstopp_hord = false;
static int m_forsok_nr = 0;
static systime_t m_lage_tid = 0;
static float m_varv = 0.0f;			// senaste varv/min (mekaniskt, utan tecken)
static float m_strom = 0.0f;		// senaste motorström (A)
static float m_duty = 0.0f;			// senaste duty (utan tecken); batteriström ≈ motorström · duty
static float m_vin = 0.0f;			// batterispänningen enligt Maxim+ (V)
static bool m_status_ok = false;
static float m_batt_a = 0.0f;		// laddström in i batteriet enligt Maxim+ STATUS 4 (A, positiv = laddar)
static bool m_batt_ok = false;		// STATUS 4 hörs (färsk)
static bool m_vin_farsk = false;	// 30.32: STATUS 5 (batterispänningen) färsk
static bool m_vin_ok = false;		// 30.32: färsk och inom GEN_VIN_MIN_V-GEN_VIN_MAX_V
static float m_ladd_bor_a = 0.0f;	// 30.32: laddströmmen efter ändringstaktsbegränsningen
// Ett startförsök stoppades av nödstoppet efter att generator_start tagit emot det;
// meddelandet skrivs av tråden (en gång per försök).
static volatile bool m_start_avbruten = false;

static THD_WORKING_AREA(gen_thread_wa, 1024);
static THD_FUNCTION(gen_thread, arg);
static void terminal_gen(int argc, const char **argv);
static void skicka_stoppkabel(void);
static void skicka_stoppkabel_varde(bool far_ga_nu);

static const char *lage_namn(GEN_LAGE l) {
	switch (l) {
	case GEN_AV: return "AV";
	case GEN_VEVAR: return "VEVAR";
	case GEN_KOLLAR: return "KOLLAR";
	case GEN_PAUS: return "PAUS";
	case GEN_LADDAR: return "LADDAR";
	case GEN_STOPPAR: return "STOPPAR";
	case GEN_STOPPAD_FEL: return "FEL";
	}
	return "?";
}

static const char *fel_namn(GEN_FEL f) {
	switch (f) {
	case GEN_FEL_INGET: return "inget";
	case GEN_FEL_STARTADE_INTE: return "startade inte";
	case GEN_FEL_TJUVSTOPP: return "Hondan stannade under laddning";
	case GEN_FEL_OVERVARV: return "overvarv";
	case GEN_FEL_CAN: return "ingen status fran Maxim+ pa CAN";
	case GEN_FEL_NODSTOPP: return "nodstopp";
	case GEN_FEL_INGEN_KONTAKT: return "ingen kontakt med foraren";
	case GEN_FEL_EJ_KONFIG: return "inget generator-ID";
	case GEN_FEL_VRIDS_INTE: return "motorn vrids inte vid vevning";
	case GEN_FEL_OVERSPANNING: return "overspanning (batteriet bortkopplat?)";
	case GEN_FEL_SPANNING: return "batterispanning fran Maxim+ saknas eller orimlig";
	case GEN_FEL_STANNAR_INTE: return "Hondan stannar inte (stoppkabel/rela?)";
	}
	return "?";
}

/*
 * Millisekunder sedan t. 30.32: ChibiOS 3.0.5 ST2MS räknar n * 1000 i 32 bitar och slår över
 * efter 429,5 s vid 10 kHz (sek_i_lage började om från 0 var 7:e minut: vinterladdningen kom
 * aldrig över 5 A). Här delas i stället ned först; räcker till systickens eget omslag (4,97 dygn).
 */
static uint32_t ms_sedan(systime_t t) {
	return (uint32_t)(chVTTimeElapsedSinceX(t) / (systime_t)(CH_CFG_ST_FREQUENCY / 1000));
}

static float sek_i_lage(void) {
	return (float)ms_sedan(m_lage_tid) / 1000.0f;
}

static void skicka_status(void) {
	unsigned char buf[24];
	int len = generator_status_paket(buf, (unsigned char)main_id);
	commands_send_packet(buf, len);
}

static void satt_lage(GEN_LAGE l) {
	if (l != m_lage) {
		commands_printf("Elverk: %s -> %s", lage_namn(m_lage), lage_namn(l));
	}
	m_lage = l;
	m_lage_tid = chVTGetSystemTimeX();
	if (l == GEN_LADDAR) {
		m_ladd_korr_a = 0.0f;
		m_ladd_bor_a = 0.0f;
	}
	if (l == GEN_VEVAR || l == GEN_AV) {
		m_hoppa_varm = false;	// ny start: uppvärmningen gäller igen
	}
	skicka_stoppkabel();	// direkt, inte först vid nästa 100 ms
	skicka_status();
}

static void slapp(void);

static void satt_fel(GEN_FEL f) {
	slapp();	// 30.32: alltid först (i FEL skickas inga strömkommandon alls)
	m_fel = f;
	commands_printf("Elverk FEL: %s", fel_namn(f));
	satt_lage(GEN_STOPPAD_FEL);
}

// --- CAN ----------------------------------------------------------------------

static void skicka_strom(uint8_t cmd, float ampere) {
	if (m_id < 0 || m_id > 253) {
		return;
	}
	uint8_t d[4];
	int32_t ind = 0;
	buffer_append_int32(d, (int32_t)(ampere * 1000.0f), &ind);
	comm_can_transmit_eid((uint32_t)m_id | ((uint32_t)cmd << 8), d, 4);
}

static void veva(float ampere) {
	skicka_strom(CAN_PACKET_SET_CURRENT, ampere * m_riktning);
}

static void bromsa(float ampere) {
	skicka_strom(CAN_PACKET_SET_CURRENT_BRAKE, ampere);
}

static void slapp(void) {
	skicka_strom(CAN_PACKET_SET_CURRENT, 0.0f);
}

static bool far_ga(void) {
	return m_lage == GEN_VEVAR || m_lage == GEN_KOLLAR || m_lage == GEN_PAUS ||
			m_lage == GEN_LADDAR;
}

static void skicka_stoppkabel(void) {
	skicka_stoppkabel_varde(far_ga());
}

static void skicka_stoppkabel_varde(bool far_ga_nu) {
	uint8_t d[3];
	d[0] = 0x47;
	d[1] = far_ga_nu ? 1 : 0;
	d[2] = (uint8_t)(m_id < 0 ? 255 : m_id);
	comm_can_transmit_sid(GEN_CAN_SID, d, 3);
}

static void las_status(void) {
	m_status_ok = false;
	m_vin_farsk = false;
	m_vin_ok = false;
	if (m_id < 0) {
		return;
	}
	can_status_msg *st = comm_can_get_status_msg_id(m_id);
	if (!st) {
		return;
	}
	if (ms_sedan(st->rx_time) > GEN_CAN_TYST_MS) {
		return;
	}
	m_status_ok = true;
	m_varv = fabsf(st->rpm) / (m_polpar > 0.5f ? m_polpar : 1.0f);
	m_strom = st->current;
	m_duty = fabsf(st->duty);
	m_vin = st->v_in;
	m_vin_farsk = st->rx_time_5 != 0 && ms_sedan(st->rx_time_5) <= GEN_CAN_TYST_MS;
	m_vin_ok = m_vin_farsk && m_vin >= GEN_VIN_MIN_V && m_vin <= GEN_VIN_MAX_V;
	m_batt_ok = st->rx_time_4 != 0 && ms_sedan(st->rx_time_4) <= GEN_CAN_TYST_MS;
	m_batt_a = m_batt_ok ? -st->current_in : 0.0f;
}

/** Bromsström i motorn för en önskad laddström till batteriet (I_batt ≈ I_motor · duty · verk). */
static float motorstrom_for_batteri(float batteri_a) {
	float d = m_duty > GEN_LADD_MIN_DUTY ? m_duty : GEN_LADD_MIN_DUTY;
	float v = m_verk > 0.5f ? m_verk : 0.5f;
	float a = batteri_a / (d * v);
	if (a < 0.0f) {
		a = 0.0f;
	}
	return a < m_laddmax_a ? a : m_laddmax_a;
}

/**
 * Önskad laddström -> bromsström, med långsam I-rättning mot Maxim+ uppmätta batteriström
 * när den hörs. Rättningen fryses (anti-windup) när motorströmmen slår i `laddmax` och
 * under upprampningen; den nollas när laddningen börjar (satt_lage).
 */
static float laddstrom_reglerad(float batteri_a, bool rampar) {
	if (m_batt_ok && !rampar && batteri_a > 0.5f) {
		float fel = batteri_a - m_batt_a;
		float ny = m_ladd_korr_a + GEN_KORR_KI * fel * (float)GEN_PERIOD_MS / 1000.0f;
		bool i_taket = motorstrom_for_batteri(batteri_a + m_ladd_korr_a) >= m_laddmax_a;
		if (!(i_taket && ny > m_ladd_korr_a)) {
			m_ladd_korr_a = ny;
		}
		if (m_ladd_korr_a > GEN_KORR_MAX_A) {
			m_ladd_korr_a = GEN_KORR_MAX_A;
		} else if (m_ladd_korr_a < -GEN_KORR_MAX_A) {
			m_ladd_korr_a = -GEN_KORR_MAX_A;
		}
	}
	return motorstrom_for_batteri(batteri_a + m_ladd_korr_a);
}

// --- Gränssnitt ---------------------------------------------------------------

// Ett meddelande per vägrat startförsök (Car_Client skickar nödstopp var 200:e ms tills
// ÅTERSTÄLL trycks; utan det här gjorde `gen start` ingenting utan att säga varför).
#define GEN_START_VAGRAS_TEXT	"Elverk: start vagras, nodstoppet ar sparrat (tryck ATERSTALL)"

static bool nodstopp_sparrar(void) {
	if (!nodstopp_di_tillater_start()) {
		return true;	// MP101:s DI1: intryckt eller spärrad (väntar på stoppkommando)
	}
	return m_nodstopp_hord && ms_sedan(m_nodstopp_tid) < GEN_NODSTOPP_SPARR_MS;
}

void generator_start(void) {
	if (nodstopp_sparrar()) {
		commands_printf(GEN_START_VAGRAS_TEXT);
		return;
	}
	m_start_avbruten = false;
	m_vill_start = true;
	m_vill_stopp = false;
}

void generator_stopp(void) {
	m_vill_stopp = true;
	m_vill_start = false;
}

void generator_nodstopp(void) {
	// Läget byts i tråden (m_vill_nodstopp hanteras först i varje varv), men
	// stoppkabeln jordas och motorn släpps direkt härifrån.
	if (m_vill_start) {
		m_start_avbruten = true;	// tråden säger till (en gång)
	}
	m_vill_start = false;
	m_vill_stopp = false;
	m_auto = false;
	m_vill_nodstopp = true;
	m_nodstopp_tid = chVTGetSystemTimeX();
	m_nodstopp_hord = true;
	slapp();
	skicka_stoppkabel_varde(false);
}

void generator_auto(bool pa) {
	if (pa && nodstopp_sparrar()) {
		commands_printf("Elverk: automatik vagras, nodstoppet ar sparrat (tryck ATERSTALL)");
		return;
	}
	m_auto = pa;
}

GEN_LAGE generator_lage(void) {
	return m_lage;
}

GEN_FEL generator_fel(void) {
	return m_fel;
}

bool generator_vin(float *v) {
	// m_vin/m_status_ok uppdateras av tråden var 20:e ms (las_status).
	float vin = m_vin;
	if (!m_status_ok || !m_vin_farsk || vin <= 1.0f) {
		return false;
	}
	*v = vin;
	return true;
}

float generator_effekt_faktor(void) {
	GEN_LAGE l = m_lage;
	if (l == GEN_VEVAR || l == GEN_KOLLAR || l == GEN_PAUS || l == GEN_LADDAR) {
		return m_tak;
	}
	return 1.0f;
}

/*
 * Uppvärmningens fas under LADDAR: 0 = ingen (full laddning), 1 = värmer upp utan laddning
 * (varmvila), 2 = mjukladdning (varmtid). *kvar_s = sekunder kvar av fasen.
 */
static int varm_fas(float *kvar_s) {
	*kvar_s = 0.0f;
	if (m_lage != GEN_LADDAR || m_hoppa_varm) {
		return 0;
	}
	float s = sek_i_lage();
	float vila_s = m_varm_vila_min > 0.01f ? m_varm_vila_min * 60.0f : 0.0f;
	float varm_s = m_varm_min > 0.01f ? m_varm_min * 60.0f : 0.0f;
	if (s < vila_s) {
		*kvar_s = vila_s - s;
		return 1;
	}
	if (s < vila_s + varm_s) {
		*kvar_s = vila_s + varm_s - s;
		return 2;
	}
	return 0;
}

void generator_hoppa_uppvarmning(void) {
	if (m_lage == GEN_LADDAR && !m_hoppa_varm) {
		m_hoppa_varm = true;
		commands_printf("Elverk: uppvarmningen hoppas over, full laddning");
	}
}

/*
 * [id][CMD_GENERATOR][läge u8][fel u8][varv/min i16][ström A*10 i16]
 * [batteri V*10 u16][försök u8][auto u8][laddström A*10 u16][status ok u8]
 * 30.31: [uppvärmningsfas u8: 0 ingen, 1 värmer utan laddning, 2 mjukladdning][kvar s u16]
 */
int generator_status_paket(unsigned char *buf, unsigned char id_ret) {
	int32_t ind = 0;
	buf[ind++] = id_ret;
	buf[ind++] = CMD_GENERATOR;
	buf[ind++] = (uint8_t)m_lage;
	buf[ind++] = (uint8_t)m_fel;
	buffer_append_int16(buf, (int16_t)m_varv, &ind);
	buffer_append_int16(buf, (int16_t)(m_strom * 10.0f), &ind);
	buffer_append_uint16(buf, (uint16_t)(m_vin * 10.0f), &ind);
	buf[ind++] = (uint8_t)m_forsok_nr;
	buf[ind++] = m_auto ? 1 : 0;
	buffer_append_uint16(buf, (uint16_t)(m_ladd_a * 10.0f), &ind);
	buf[ind++] = m_status_ok ? 1 : 0;
	float kvar = 0.0f;
	buf[ind++] = (uint8_t)varm_fas(&kvar);
	buffer_append_uint16(buf, (uint16_t)kvar, &ind);
	return ind;
}

void generator_init(void) {
	m_lage_tid = chVTGetSystemTimeX();
	chThdCreateStatic(gen_thread_wa, sizeof(gen_thread_wa), NORMALPRIO, gen_thread, NULL);
	terminal_register_command_callback(
			"gen",
			"Elverk med fjarrstart (Honda + Goldenmotor + Maxim+ pa CAN). Utan argument: visa lage.\n"
			"  start | stopp | auto pa|av | hoppa (hoppa over uppvarmningen)\n"
			"  id N, polpar N, riktning 1|-1, vev A, vevramp S, vevtid S, forsok N, paus S,\n"
			"  startvarv R, gaarvarv R, kolla S, ladd A (till batteriet), laddramp S, laddmax A (i motorn),\n"
			"  verk X (motor+Maxim verkningsgrad 0,5-1, 0,87 matt; rattas mot batteristrommen om STATUS 4 hors),\n"
			"  stoppvarv R, maxvarv R,\n"
			"  varmvila MIN (ingen laddning forst, Hondan varmer), varmtid MIN, varmladd A (sedan lag laddstrom);\n"
			"    varmvila 0 + varmtid 0 = sommar,\n"
			"  tak X (drivningens duty-faktor under drift), full V, trappa V (nedtrappning fore full),\n"
			"  maxspanning V (overspanningsfel), startspanning V, tapp S\n"
			"  (installningarna nollstalls vid omstart)",
			"[start|stopp|auto pa|av|NAMN VARDE]",
			terminal_gen);
}

// --- Förloppet ----------------------------------------------------------------

static THD_FUNCTION(gen_thread, arg) {
	(void)arg;
	chRegSetThreadName("Generator");

	systime_t sid_tid = 0, status_tid = 0, lag_varv_tid = 0, auto_under_sedan = 0;
	bool auto_under = false;
	bool lag_varv = false;
	systime_t kontakt_tapp = 0;
	bool hade_kontakt = true;

	for (;;) {
		chThdSleepMilliseconds(GEN_PERIOD_MS);
		las_status();

		// Kommandon. Nödstoppet först.
		if (m_start_avbruten) {
			m_start_avbruten = false;
			commands_printf(GEN_START_VAGRAS_TEXT);
		}
		if (m_vill_nodstopp) {
			m_vill_nodstopp = false;
			m_vill_start = false;
			if (m_lage != GEN_AV && m_lage != GEN_STOPPAD_FEL) {
				slapp();
				satt_fel(GEN_FEL_NODSTOPP);
			}
		}
		if (m_vill_stopp) {
			m_vill_stopp = false;
			m_auto = false;
			if (m_lage == GEN_STOPPAD_FEL) {
				m_fel = GEN_FEL_INGET;
				satt_lage(GEN_AV);	// kvittera felet
			} else if (m_lage != GEN_AV) {
				satt_lage(GEN_STOPPAR);
			}
		}
		if (m_vill_start) {
			m_vill_start = false;
			if (nodstopp_sparrar()) {
				// nödstopp mellan kommandot och tråden
				commands_printf(GEN_START_VAGRAS_TEXT);
			} else if (m_lage == GEN_AV || m_lage == GEN_STOPPAD_FEL || m_lage == GEN_STOPPAR) {
				m_fel = GEN_FEL_INGET;
				if (m_id < 0) {
					satt_fel(GEN_FEL_EJ_KONFIG);
				} else if (!m_status_ok) {
					satt_fel(GEN_FEL_CAN);
				} else if (!m_vin_ok) {
					commands_printf("Elverk: batterispanningen %.1f V %s", (double)m_vin,
							m_vin_farsk ? "ar orimlig (40-58 V)" : "hors inte (STATUS 5 pa i Maxim+?)");
					satt_fel(GEN_FEL_SPANNING);
				} else if (m_varv > m_gaarvarv) {
					m_forsok_nr = 0;
					satt_lage(GEN_LADDAR);	// den går redan (startad för hand)
				} else {
					m_forsok_nr = 1;
					satt_lage(GEN_VEVAR);
				}
			}
		}

		// Batteriautomatiken: spänningen ska ha legat under startspanning i GEN_AUTO_LAG_MS
		// (spänningen sjunker tillfälligt vid gaspådrag och ska inte starta Hondan).
		bool under = m_auto && m_status_ok && m_vin_ok && m_start_v > 1.0f && m_lage == GEN_AV &&
				m_vin < m_start_v;
		if (!under) {
			auto_under_sedan = 0;
			auto_under = false;
		} else if (!auto_under) {
			auto_under = true;
			auto_under_sedan = chVTGetSystemTimeX();
		}
		if (under && !nodstopp_sparrar() &&
				ms_sedan(auto_under_sedan) >= GEN_AUTO_LAG_MS) {
			auto_under = false;
			commands_printf("Elverk: automatisk start (%.1f V < %.1f V)",
					(double)m_vin, (double)m_start_v);
			m_forsok_nr = 1;
			satt_lage(GEN_VEVAR);
		}

		// Kontakt med föraren (inte i automatiken: där ska den gå obemannad)
		if (timeout_has_timeout()) {
			if (hade_kontakt) {
				kontakt_tapp = chVTGetSystemTimeX();
				hade_kontakt = false;
			}
		} else {
			hade_kontakt = true;
		}
		if (!m_auto && m_tapp_s > 0.0f && !hade_kontakt && far_ga() &&
				(float)ms_sedan(kontakt_tapp) > m_tapp_s * 1000.0f) {
			m_fel = GEN_FEL_INGEN_KONTAKT;
			commands_printf("Elverk: ingen kontakt med foraren pa %.0f s, stoppar",
					(double)m_tapp_s);
			satt_lage(GEN_STOPPAR);
		}

		// Tyst CAN under drift
		if (far_ga() && !m_status_ok) {
			satt_fel(GEN_FEL_CAN);
		}

		// Överspänning: batteriet tar inte emot strömmen (BMS bröt, säkring, kabel).
		// Maxim+ egen l_max_vin/l_battery_regen_cut är det snabba skyddet; detta är reserven.
		if ((far_ga() || m_lage == GEN_STOPPAR) && m_status_ok && m_vin_farsk && m_vin > 1.0f) {
			bool hopp = m_vin_forra > 1.0f && (m_vin - m_vin_forra) > GEN_VIN_HOPP_V;
			if ((m_maxspanning_v > 1.0f && m_vin > m_maxspanning_v) || hopp) {
				slapp();
				commands_printf("Elverk: OVERSPANNING %.1f V (forra %.1f V), slapper bromsen",
						(double)m_vin, (double)m_vin_forra);
				satt_fel(GEN_FEL_OVERSPANNING);
			}
		}
		m_vin_forra = (m_status_ok && m_vin_farsk) ? m_vin : 0.0f;

		// 30.32: utan färsk och rimlig batterispänning verkar varken `full`, nedtrappningen eller
		// överspänningsskyddet: släpp och fel (gäller vevning och laddning; tyst CAN tas ovan).
		if (far_ga() && m_status_ok && !m_vin_ok) {
			commands_printf("Elverk: batterispanningen %.1f V %s, slapper", (double)m_vin,
					m_vin_farsk ? "ar orimlig (40-58 V)" : "hors inte langre (STATUS 5)");
			satt_fel(GEN_FEL_SPANNING);
		}

		float t = sek_i_lage();
		switch (m_lage) {
		case GEN_AV:
			// Inga strömkommandon: VESC:ens egen timeout släpper motorn.
			break;

		case GEN_STOPPAD_FEL:
			// Inga strömkommandon. 30.32: stoppvakten även efter fel (satt_fel går direkt hit
			// utan STOPPAR): går Hondan fortfarande efter GEN_STANNA_S har jordningen inte verkat.
			if (m_fel != GEN_FEL_STANNAR_INTE && m_status_ok && t > GEN_STANNA_S &&
					m_varv > GEN_STANNAR_VARV) {
				commands_printf("Elverk: Hondan gar fortfarande (%.0f varv/min) %.0f s efter felet",
						(double)m_varv, (double)GEN_STANNA_S);
				m_fel = GEN_FEL_STANNAR_INTE;
				commands_printf("Elverk FEL: %s", fel_namn(m_fel));
				skicka_status();
			}
			break;

		case GEN_VEVAR: {
			float a = m_vev_a;
			if (m_vev_ramp_s > 0.01f && t < m_vev_ramp_s) {
				a *= t / m_vev_ramp_s;
			}
			veva(a);
			if (m_varv > m_maxvarv) {
				satt_fel(GEN_FEL_OVERVARV);
			} else if (m_varv > m_startvarv) {
				slapp();
				satt_lage(GEN_KOLLAR);
			} else if (t > 1.0f && m_varv < 30.0f && fabsf(m_strom) > 0.5f * m_vev_a) {
				// full ström men stillastående: fastkörd eller fel inkopplad
				slapp();
				satt_fel(GEN_FEL_VRIDS_INTE);
			} else if (t > m_vev_tid_s) {
				slapp();
				satt_lage(GEN_PAUS);
			}
		} break;

		case GEN_KOLLAR:
			slapp();
			if (m_varv > m_maxvarv) {
				satt_fel(GEN_FEL_OVERVARV);
			} else if (t > m_kolla_s) {
				if (m_varv > m_gaarvarv) {
					commands_printf("Elverk: Hondan gar (%.0f varv/min), forsok %d",
							(double)m_varv, m_forsok_nr);
					satt_lage(GEN_LADDAR);
				} else {
					satt_lage(GEN_PAUS);
				}
			}
			break;

		case GEN_PAUS:
			slapp();
			if (m_varv > m_gaarvarv && t > 1.0f) {
				satt_lage(GEN_LADDAR);	// tände sent
			} else if (t > m_paus_s) {
				if (m_forsok_nr >= m_forsok) {
					satt_fel(GEN_FEL_STARTADE_INTE);
				} else {
					m_forsok_nr++;
					satt_lage(GEN_VEVAR);
				}
			}
			break;

		case GEN_LADDAR: {
			// Vinterstart: först `varmvila` min utan laddning (Hondan går och värmer),
			// sedan `varmtid` min med `varmladd` A, sedan upp till full laddström.
			const float vila_s = (m_varm_vila_min > 0.01f && !m_hoppa_varm) ? m_varm_vila_min * 60.0f : 0.0f;
			const bool vilar = t < vila_s;
			const float tl = t - vila_s;	// tid sedan laddningen började
			float a = m_ladd_a;
			if (m_varm_min > 0.01f && !m_hoppa_varm) {
				float varm_s = m_varm_min * 60.0f;
				float lag = fminf(m_varm_a, m_ladd_a);
				if (tl < varm_s) {
					a = lag;
				} else if (tl < varm_s + GEN_VARM_RAMP_S) {
					a = lag + (m_ladd_a - lag) * (tl - varm_s) / GEN_VARM_RAMP_S;
				}
			}
			bool rampar = m_ladd_ramp_s > 0.01f && tl < m_ladd_ramp_s;
			if (rampar) {
				a *= (tl > 0.0f ? tl : 0.0f) / m_ladd_ramp_s;
			}
			// Nära fullt: trappa ned (som en laddares konstantspänningsfas)
			if (m_full_v > 1.0f && m_trappa_v > 0.05f && m_vin > m_full_v - m_trappa_v) {
				float k = (m_full_v - m_vin) / m_trappa_v;
				a *= k < GEN_TRAPPA_MIN ? GEN_TRAPPA_MIN : k;
			}
			// 30.32: ändringstakten (mot pendling i nedtrappningen och hopp vid `gen hoppa`)
			if (vilar) {
				m_ladd_bor_a = 0.0f;
			} else {
				const float upp = GEN_LADD_UPP_A_S * (float)GEN_PERIOD_MS / 1000.0f;
				const float ned = GEN_LADD_NED_A_S * (float)GEN_PERIOD_MS / 1000.0f;
				if (a > m_ladd_bor_a + upp) {
					m_ladd_bor_a += upp;
					rampar = true;	// rättningen fryses medan strömmen rampar upp
				} else if (a < m_ladd_bor_a - ned) {
					m_ladd_bor_a -= ned;
				} else {
					m_ladd_bor_a = a;
				}
			}
			if (vilar) {
				slapp();	// ingen bromsning: Hondan går fritt och värmer
			} else {
				bromsa(laddstrom_reglerad(m_ladd_bor_a, rampar));
			}
			if (m_varv > m_maxvarv) {
				satt_fel(GEN_FEL_OVERVARV);
				break;
			}
			if (m_varv < m_stoppvarv && t > 1.0f) {
				if (!lag_varv) {
					lag_varv = true;
					lag_varv_tid = chVTGetSystemTimeX();
				} else if (ms_sedan(lag_varv_tid) > 1000) {
					lag_varv = false;
					slapp();
					satt_fel(GEN_FEL_TJUVSTOPP);
					break;
				}
			} else {
				lag_varv = false;
			}
			if (m_full_v > 1.0f && m_vin > m_full_v) {
				commands_printf("Elverk: batteriet fullt (%.1f V > %.1f V), stoppar",
						(double)m_vin, (double)m_full_v);
				satt_lage(GEN_STOPPAR);
			}
		} break;

		case GEN_STOPPAR:
			slapp();
			if (m_status_ok && t > GEN_STANNA_S && m_varv > GEN_STANNAR_VARV) {
				// 30.32: stoppkabeln jordad men Hondan går: relä, kabel eller Lisp-skriptet
				commands_printf("Elverk: Hondan gar fortfarande (%.0f varv/min) %.0f s efter stopp",
						(double)m_varv, (double)GEN_STANNA_S);
				satt_fel(GEN_FEL_STANNAR_INTE);
			} else if ((m_varv < 100.0f && t > 1.0f) || t > GEN_STANNA_S || !m_status_ok) {
				if (m_fel != GEN_FEL_INGET) {
					satt_lage(GEN_STOPPAD_FEL);
				} else {
					satt_lage(GEN_AV);
				}
			}
			break;
		}

		if (chVTTimeElapsedSinceX(sid_tid) >= MS2ST(GEN_SID_PERIOD_MS)) {
			sid_tid = chVTGetSystemTimeX();
			skicka_stoppkabel();
		}
		if (m_lage != GEN_AV && chVTTimeElapsedSinceX(status_tid) >= MS2ST(GEN_STATUS_PERIOD_MS)) {
			status_tid = chVTGetSystemTimeX();
			skicka_status();
		}
	}
}

// --- Terminal -----------------------------------------------------------------

typedef struct {
	const char *namn;
	float *varde;
	float min, max;
} gen_param;

/** 30.32: kombinationer som inte får ställas in (NULL = ok). */
static const char *installningar_fel(void) {
	if (!(m_maxspanning_v > 0.0f)) {
		return "maxspanning maste vara over 0";
	}
	if (m_full_v > 0.0f && m_full_v >= m_maxspanning_v) {
		return "full maste vara under maxspanning";
	}
	if (m_start_v > 0.0f && m_full_v > 0.0f && m_start_v >= m_full_v) {
		return "startspanning maste vara under full (annars startar och stannar den om och om igen)";
	}
	return NULL;
}

static void terminal_gen(int argc, const char **argv) {
	static float id_f, forsok_f;
	id_f = (float)m_id;
	forsok_f = (float)m_forsok;
	const gen_param p[] = {
		{"id", &id_f, -1.0f, 253.0f},
		{"polpar", &m_polpar, 1.0f, 30.0f},
		{"riktning", &m_riktning, -1.0f, 1.0f},
		{"vev", &m_vev_a, 0.0f, 300.0f},
		{"vevramp", &m_vev_ramp_s, 0.0f, 3.0f},
		{"vevtid", &m_vev_tid_s, 0.5f, 10.0f},
		{"forsok", &forsok_f, 1.0f, 10.0f},
		{"paus", &m_paus_s, 0.5f, 30.0f},
		{"startvarv", &m_startvarv, 100.0f, 4000.0f},
		{"gaarvarv", &m_gaarvarv, 100.0f, 4000.0f},
		{"kolla", &m_kolla_s, 0.2f, 5.0f},
		{"ladd", &m_ladd_a, 0.0f, 150.0f},
		{"laddramp", &m_ladd_ramp_s, 0.0f, 20.0f},
		{"laddmax", &m_laddmax_a, 0.0f, 150.0f},
		{"verk", &m_verk, 0.5f, 1.0f},
		{"varmvila", &m_varm_vila_min, 0.0f, 60.0f},
		{"varmtid", &m_varm_min, 0.0f, 60.0f},
		{"varmladd", &m_varm_a, 0.0f, 50.0f},
		{"stoppvarv", &m_stoppvarv, 100.0f, 4000.0f},
		{"maxvarv", &m_maxvarv, 1000.0f, 6000.0f},
		{"tak", &m_tak, 0.0f, 1.0f},
		{"full", &m_full_v, 0.0f, GEN_VIN_MAX_V},
		{"trappa", &m_trappa_v, 0.0f, 10.0f},
		{"maxspanning", &m_maxspanning_v, GEN_VIN_MIN_V, GEN_VIN_MAX_V},	// 30.32: kan inte stängas av
		{"startspanning", &m_start_v, 0.0f, GEN_VIN_MAX_V},
		{"tapp", &m_tapp_s, 0.0f, 3600.0f},
	};
	const int n = sizeof(p) / sizeof(p[0]);

	if (argc >= 2) {
		if (strcmp(argv[1], "start") == 0) {
			generator_start();
		} else if (strcmp(argv[1], "stopp") == 0) {
			generator_stopp();
		} else if (strcmp(argv[1], "hoppa") == 0) {
			generator_hoppa_uppvarmning();
		} else if (strcmp(argv[1], "auto") == 0 && argc >= 3) {
			generator_auto(strcmp(argv[2], "pa") == 0);
		} else if (argc >= 3) {
			float x = 0.0f;
			bool hittad = false;
			if (sscanf(argv[2], "%f", &x) == 1) {
				for (int i = 0;i < n;i++) {
					if (strcmp(argv[1], p[i].namn) == 0) {
						hittad = true;
						if (x >= p[i].min && x <= p[i].max) {
							const float forra = *p[i].varde;
							*p[i].varde = x;
							const char *varfor = installningar_fel();
							if (varfor) {
								*p[i].varde = forra;	// 30.32: ogiltig kombination, behåll
								commands_printf("gen %s %.2f vagras: %s", p[i].namn, (double)x, varfor);
							}
						} else {
							commands_printf("%s: %.1f-%.1f", p[i].namn,
									(double)p[i].min, (double)p[i].max);
						}
					}
				}
			}
			if (!hittad) {
				commands_printf("Okant: gen %s %s", argv[1], argv[2]);
			}
			if (m_lage == GEN_AV || m_lage == GEN_STOPPAD_FEL) {
				m_id = (int)id_f;	// byt bara ID när elverket står
			}
			m_forsok = (int)forsok_f;
			m_riktning = m_riktning < 0.0f ? -1.0f : 1.0f;
		}
		chThdSleepMilliseconds(60);
	}

	commands_printf("Elverk: %s, fel: %s, forsok %d/%d, auto %s",
			lage_namn(m_lage), fel_namn(m_fel), m_forsok_nr, m_forsok, m_auto ? "pa" : "av");
	commands_printf("  Maxim+ ID %d: %s, %.0f varv/min, %.1f A, %.1f V",
			m_id, m_status_ok ? "hors" : "HORS INTE", (double)m_varv, (double)m_strom,
			(double)m_vin);
	if (m_batt_ok) {
		commands_printf("  Batteristrom (STATUS 4): %.1f A in, rattning %+.1f A",
				(double)m_batt_a, (double)m_ladd_korr_a);
	} else {
		commands_printf("  Batteristrom: STATUS 4 hors inte (bara verk %.2f, ingen rattning)",
				(double)m_verk);
	}
	{
		float kvar = 0.0f;
		int fas = varm_fas(&kvar);
		if (fas == 1) {
			commands_printf("  Varmer upp utan laddning: %.0f min kvar (gen hoppa = full laddning nu)", (double)(kvar / 60.0f));
		} else if (fas == 2) {
			commands_printf("  Varmladdning: %.1f A, %.0f min kvar (gen hoppa = full laddning nu)",
					(double)fminf(m_varm_a, m_ladd_a), (double)(kvar / 60.0f));
		}
	}
	for (int i = 0;i < n;i++) {
		commands_printf("  %-13s %.2f", p[i].namn, (double)*p[i].varde);
	}
}
