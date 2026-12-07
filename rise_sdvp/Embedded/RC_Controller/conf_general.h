
/*
	Copyright 2016 - 2017 Benjamin Vedder	benjamin@vedder.se

	This program is free software: you can redistribute it and/or modify
    it under the terms of the GNU General Public License as published by
    the Free Software Foundation, either version 3 of the License, or
    (at your option) any later version.

    This program is distributed in the hope that it will be useful,
    but WITHOUT ANY WARRANTY; without even the implied warranty of
    MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
    GNU General Public License for more details.

    You should have received a copy of the GNU General Public License
    along with this program.  If not, see <http://www.gnu.org/licenses/>.
 */

#ifndef CONF_GENERAL_H_
#define CONF_GENERAL_H_

#include "datatypes.h"

#define MAIN_MODE_VEHICLE 				0

// Main mode
#ifndef MAIN_MODE
#define MAIN_MODE					MAIN_MODE_VEHICLE
#endif

// Mode macros
#define MAIN_MODE_IS_VEHICLE		(MAIN_MODE == MAIN_MODE_VEHICLE)

// Firmware version
#define FW_VERSION_MAJOR			31
#define FW_VERSION_MINOR			5	// 31.5 (2026-12-05, riskanalysen FMV, åtgärd A1 och A4): nödstoppsspärren på DI1 släpps bara av ÅTERSTÄLL, CMD_EMERGENCY_STOP med flaggan 1 ([id][76][1]), inte längre av fart 0/spaken i mitten/autopilot av eller ett vanligt [id][76] (prov host_test/nodstopp); heartbeat-tiden hålls inom 0,5-3 s och kan inte stängas av (0 eller trasigt = 1,0 s, prov host_test/heartbeat); styrkortets egen vakthund (IWDG, ca 4 s) startas sist i uppstarten och matas i huvudloopen. 31.4 (2026-12-04): autopilotens gas går till maskinens egna drivmotorer när sidorna inte är inställda: varje VESC med aktivitet 10 i inställningarna får autopilotens duty (utan differential, vänster/höger är okänt utan 20/21), och samma motorer nollas när autopiloten slutar och vid nödstopp/heartbeat; förut gick dutyn alltid till de inbyggda numren 28/36, så på FMV 1 (125/94 på aktivitet 10) styrde autopiloten men hjulen stod still (3/12); bara ett kort helt utan inställda drivmotorer använder 28/36 som förut; prov host_test/apdrivning. 31.3 (2026-12-02): elverkets grundvärden `full` 54,2 V (förut 53,6) och `trappa` 0,6 V (förut 1,0): laddproven 1/12 och 2/12 på FMV 1 visade att batteriet under 30 A laddning ligger på 53,6-53,7 V redan vid 20-30 %, så nedtrappningen styrde hela laddningen (30 A i 3 min, sedan fallande mot 16-20 A); autopilotens fartskala `diff apfart` (m/s per duty) sparas i styrkortet när den sätts (EEPROM 2003, mm/s; RCS Write rör den inte; aldrig sparat = standard 1,27 som mk1), förut nollställdes den vid omstart och FMV 1 räknade med mk1:s värde fast den går 0,60 m/s per duty (uppmätt 2/12 med RTK: 2,04 km/h vid duty 0,95). 31.2 (2026-11-27): elverkets grundvärden: laddström 30 A (förut 35; provet 25/11 gav 1,57 kW stadigt vid 30 A, 35 A provades aldrig klart) och drivningens tak medan elverket går 0,75 (förut 0,5). Båda ändras fortfarande live med `gen ladd` och `gen tak` och nollställs vid omstart. 31.1 (2026-11-27): ny huvudversion 31 (Jonte: "så jobbar vi från 31"), samma firmware som 30.33 plus ett nytt grundvärde: heartbeat 1,0 s på ett kort som aldrig fått inställningar (förut 3,0 s; redan inställda kort behåller sitt värde). RControlStation måste känna till 31.1 (mSupportedFirmwares), annars kopplar den ner bilen. 30.33 (2026-11-24): funktionsgranskningen 2026-11-24: heartbeat nollställs bara av förarens kommandon (CMD_HEARTBEAT från RCS var 300:e ms, RC_CONTROL, RC_CONTROL_ADV, AP_SET_ACTIVE, SERVO_DIRECT, HYDRAULIC_MOVE, STATE_CONTROL), inte av Car_Clients terminalkommando, tillståndsfrågor, tid, inställningar eller rutter, så heartbeat stoppar autopiloten när länken RCS-Car_Client dör (förut hölls den vid liv lokalt på roboten); nytt CMD_EMERGENCY_STOP (76): allt stannar direkt (autopiloten av, bandvagnsvändningen avbruten, drivsidorna duty 0 utan ramp, styrmotorn stilla), samma stopp vid nödstopp DI1 och när heartbeat löser ut (förut fortsatte vändningen ca 1 s och styrmotorn upp till 3 s; heartbeat-bromsen gick till en slumpvis VESC, nu båda drivmotorerna under lås och inte alls på RobAnt); förfluten tid räknas utan ST2MS-överslag (tid.h) i gasrampen, vändningen, autopiloten, positionen, VESC-åldern, lägesknappen och loggen: sidorna kunde rampa upp mot autopilotens sista duty i 0,5 s var 7:e minut efter avslutad autopilot; fartmålet och fartens I-del nollas när autopiloten slutar; autopiloten tar första skärningen i ordning från närmaste segment och flyttar närmaste segment högst ett steg per varv (förut sista skärningen inom 8 punkter: genade till grannraden när radavståndet var mindre än tittavståndet), banan slutar först när sista punkten passerats (förut ett tittavstånd för tidigt), stannar (rutten kvar) utan giltig GPS-position på 2 s (ap_gpsvakt 0 stänger av, Float godtas), sidofelets I-del bara på raka delar med läckage och nollning per rad (laddades upp i U-svängar); vinkelstyrningen under autopilot har eget dödband 0,6/1,2 grader (styrlage apdodband/apaterstart) och "står på målet" släpps mot målet där den ställde sig (förut kunde målet glida 3 grader: vingel); rutten tar högst 1999 punkter och svarar inte på uppladdning när den är full (förut slog bufferten runt tyst); ny ENU-nollpunkt räknar om rutten och positionen (ligger kvar i verkligheten), basstationen (Use RTCM base as ENU ref) sätter nollpunkten bara om ingen satts sedan start (förut vid varje RTCM 1005/1006, VRS flyttade hela rutten), CMD_GET_ENU_REF har en byte sist: 1 = satt sedan start; GGA utan fix används inte (gav en position tusentals km bort); RCS Stopp (broms) går igenom som stopp även efter spakkörning; Repeat routes av som standard; standardvärdet för största styrvinkel rättat (var hjuldiametern); VESC-utskrifterna bara med debug 46/45. 30.32 (2026-11-24): elverket: tiden i läget slog om till 0 var 429,5:e s (ST2MS-överslag vid 10 kHz) så vinterladdningen kom aldrig över 5 A och laddningen rampade om var 7:e min, rättat även för nödstoppsspärren, tapp och CAN-färskheten; batterispänningen från Maxim+ (STATUS 5) har egen tidsstämpel och måste vara färsk (0,5 s) och rimlig (40-58 V) för start och under drift, annars släpps motorn och fel `spanning` (10); varje elverksfel släpper motorn direkt (förut höll Maxim+ t.ex. 80 A vevström i 1 s vid övervarv); fel `stannar inte` (11) om Hondan går över 500 varv/min 6 s efter stopp eller fel; laddströmmen ändras högst 2 A/s upp och 5 A/s ned (nedtrappningen pendlade mot batteriets inre resistans, `gen hoppa` hoppade 5 -> 35 A) och `trappa` är 1,0 V (förut 0,6); `gen maxspanning` 40-58 V (kan inte stängas av), `full` under maxspanning och `startspanning` under full. 30.31 (2026-11-23): uppvärmningen kan hoppas över (CMD_GENERATOR op 6, terminal gen hoppa) och statuspaketet har fas (0/1 värmer/2 mjukladdar) + sekunder kvar sist; vinterstart i tre steg: först `varmvila` 5 min utan laddning (Hondan går och värmer), sedan `varmtid` 5 min med `varmladd` 5 A, sedan full laddström (förut 10 min med 5 A); elverkets automatik startar som standard under 49,5 V (startspanning, förut 0 = av) när spänningen legat under i 30 s (inte vid gaspådrag); batterispänningen i CMD_GET_STATE i standardbygget (DRANGEN_NY, FMV .13) kommer från elverkets Maxim+ när den hörs, annars drivnings-VESC:n, sist styrkortets ADC (visade 8,1 V med drivnings-VESC:arna urkopplade); elverkets laddström räknar med förlusterna (`verk` 0,87, prov 18/11 gav bara 87 % av inställt) och rättas långsamt mot Maxim+ uppmätta batteriström när STATUS 4 hörs, standard `ladd` 35 A; `gen start` som vägras av nödstoppet (Car_Client skickar nödstopp tills ÅTERSTÄLL) säger det i terminalen i stället för att tyst inte göra något. 30.30 (2026-11-18): elverket skyddar mot överspänning: fel `overspanning` (9) och bromsen släpps direkt när batterispänningen går över `maxspanning` 55 V eller hoppar mer än 2 V mellan två varv (batteriet bortkopplat medan Maxim+ bromsar gav 107 V och brände drivningens VESC:ar på FMV .13); `full` är nu 53,6 V som standard (förut av; 4 × 12 V LiFePO4 i serie, 13,4 V/batteri ≈ 80 %) och laddströmmen trappas ned de sista `trappa` 0,6 V; differentialens hjulbas och spårvidd sparas i styrkortet när de sätts med `diff hjulbas/sparvidd` (EEPROM 2001/2002, mm; RCS Write rör dem inte; aldrig sparat = standard 1,37/1,25 som mk1), förut nollställdes de vid varje omstart (FMV .13: 1,75/1,31). 30.29 (2026-11-18): elverkets `ladd` är laddström IN I BATTERIET (bromsström i motorn = ladd / duty, högst `laddmax` 70 A; förut motorström, 30 A gav bara 20 A in); standard vevström 80 A (50 A orkade inte över kompressionen), startvarv 1600 och gaarvarv 1300 (vevningen själv når ca 1100). 30.28 (2026-11-18): elverkets varmladdning: låg laddström (varmladd 5 A) de första minuterna (varmtid 10 min, 0 = sommar) medan avgaserna värmer batterierna, sedan upp till ladd på en minut. 30.27 (2026-11-18): styrkortet hänger sig inte längre när VESC:arna skickar buffertpaket till varandra på CAN (VESC Tool, mcconf, vidarebefordran): CAN-ringbuffertens omslag hoppades över för främmande paket och kortet slutade svara (fel sedan 13/10, hängde FMV .13 17/11 och 18/11); elverk med fjärrstart (generator.c): Honda GX200 + Goldenmotor på en VESC Maxim+ via CAN, CMD_GENERATOR 152, terminal gen; drivningen begränsas (gen tak) medan elverket går. 30.26 (2026-11-12): vinkelgivaren tål en omöjlig vinkel (magneten tappad) i 1 s: senaste rimliga vinkeln behålls och styrmotorn står still under tiden, först sedan slås autocentreringen av (förut 0,3 s); vinkelgivaren följer snabbare (median av 5 + lågpass ca 0,04 s i stället för ca 0,15 s som stod still och hoppade ikapp); autocentreringens "hjulen gick åt fel håll" slår inte till av hjulens fart när spaken vickas fort (de första 0,3 s efter att målet bytt sida räknas inte, och det ska gå fel i två mätfönster i rad); förut slogs autocentreringen av hela tiden på mk1. 30.25 (2026-11-10): när heartbeat löser ut nollas manuell gas och vändning som vid nödstopp (förut bara autopiloten av, broms över 2 km/h). 30.24 (2026-10-31): autopiloten förutser (ap_forutse, MacTrac 0,5 s, övriga 0): räknar på var fordonet är om en stund, mot vingel med seg styrning (hydraulventil). 30.23 (2026-10-19): RobAnt-hjulgivaren avstudsas (en nivå måste ligga still 3 ms); med 30.21-filtret kom störningar från styrmotorn ändå igenom som 11-21 km/h och bilen på kartan sprang 10 m före GPS-punkten. 30.22 (2026-10-16): RobAnt-autopiloten drar in stående sidofel mot linjen (integrerat sidofel, högst ca 6 grader); förut kunde den köra ca 1 m bredvid linjen. 30.21 (2026-10-16): RobAnt-hjulgivaren filtrerar bort störpulser (kortare än 15 ms, ≈ 27 km/h) och har digitalt ingångsfilter; i svängar visade den 188 km/h och bilen på kartan for iväg. 30.20 (2026-10-16): RobAnt med RTK rättar positionen en tredjedel av felet mot GPS per GPS-position och kursen mot GPS-färdriktningen efter minst 0,3 m (bilen på kartan sprang ifrån GPS-punkten). 30.19 (2026-10-16): kursen tappas inte vid backning (hastighetsgivaren får körriktningen från gasrampen, GPS-kursrättningen vänder färdriktningen vid backning, vändning på stället räknas inte som körd sträcka). 30.18 (2026-10-16): knappen Autocentrering (CMD_SET_AUTOCENTRERING 151, sparas i styrkortet); givarfel (svarar inte/orimlig vinkel) slår av autocentreringen, CMD_GET_VINKEL har autocentreringens läge sist. 30.17 (2026-10-15): vinkelstyrningen driver styrmotorn med 0,8 (som manuell styrning), förut 0,6. 30.16 (2026-10-15): RCS Write kan inte radera vinkelgivarens kalibrering. 30.15 (2026-10-15): positionsberäkningen använder vinkelgivaren (kursen snurrade, autopiloten tappade bort sig). 30.14 (2026-10-15): gasramp på RobAnts drivsidor mot ABS_OVER_CURRENT (diff ramp); autopiloten kör RobAnt med duty + hastighetsgivare (förut RPM, gav ingen gas). 30.13 (2026-10-15): RobAnt ignorerar RCS gamla CMD_RC_CONTROL när ADV-kommandon kommer (bakbenen vek sig under vändning). 30.12 (2026-10-15): CMD_GET_VINKEL flyttat till 150 (143 krockade med nödstoppets statuspaket). 30.11 (2026-10-15): CMD_GET_VINKEL (143) för statusskärmens styrvinkelruta. 30.10 (2026-10-15): styrningen ökar kraften stegvis om hjulen fastnar nära rakt fram. 30.9 (2026-10-15): autopiloten styr RobAnts bakben med vinkelgivaren och får differentialen. 30.8 (2026-10-15): elektronisk differential (innersidan saktar in efter styrvinkeln), terminal diff. 30.7 (2026-10-15): styrningen går tillbaka med full fart och saktar in först sista 4,5°. 30.6 (2026-10-15): bandvagnsvändning (aktivitet 20/21/22) med bakbenen centrerade före vändningen. 30.5 (2026-10-15): självcentrerande styrning med vinkelgivaren (styr_position.c), hjuldiameter RobAnt 0,46 m. 30.4 (2026-10-13): CMD_PING_VESC_CAN (141) pingar VESC på CAN som VESC Tool, CMD_TEST_SPIN_VESC (142) provsnurr, RobAnt läser batteriet från VESC. 30.3 (2026-09-30): som 30.2 + autopiloten sätter körriktningen. 30.2 (2026-09-29): Write-hängningen rättad, heartbeat i sekunder, stopp

// IO BOARD
// #define IO_BOARD

#ifndef IS_MACTRAC
#ifndef IS_ROBANT
#define DRANGEN_NY
#endif
#endif
//#define DRANGEN_NY
#define COMMUNICATION_TIMEOUT_MSEC 6000


#ifdef DRANGEN_NY
#define IS_DRANGEN
#define VESC_LEFT 94
#define VESC_RIGHT 125
#define VESC_STEERING 113 // 9
#define LOADING 8
#define WHEEL_SENSOR                1
#endif

// RobAnt 3 — VESC-ID:n bekräftade på riktig hårdvara 2026-09-22
// (vänster=28, höger=36, styrning=76). Eget block så att Drängen/Mactrac
// inte påverkas.
#ifdef IS_ROBANT
#define IS_DRANGEN
#define ROBANT_VIN_FROM_VESC	// batteriet läses från VESC, styrkortet kan matas med 12 V
#define VESC_LEFT 28
#define VESC_RIGHT 36
#define VESC_STEERING 76
#define LOADING 8
#define WHEEL_SENSOR                1
// Hastighetsgivare ZF GS1001 på TX-kontakten (PA2): pulser från en stålskiva med hål.
// PA2 får intern pull-up (givaren har öppen kollektor).
#define WHEELSPEED_DIAM             0.46	// m, rullande diameter: ytterdiameter ca 450 mm, omkrets ca 1500 mm (mk1, 2026-10-14); finjustera med en uppmätt sträcka
#define WHEELSPEED_CNTS_PER_REV     13.0	// 13 hål Ø20 mm på Ø140 mm hålbild, skiva Ø169 mm på hjulaxeln
// Kortare tid mellan pulser är störningar (≈ 27 km/h): när man svängde visade mk1
// 188 km/h och bilen på kartan for iväg 50 m (2026-10-16).
#define WHEELSPEED_MIN_PERIOD_S     0.015
// Avstudsning: en nivå på givaren måste ligga still 3 ms för att räknas. Störspikarna
// från styrmotorn kom med mer än 15 ms mellanrum (11-21 km/h i svängar, 2026-10-19).
// Hål och plåt mellan hålen varar minst ca 10 ms i 15 km/h.
#define WHEELSPEED_MIN_LEVEL_S      0.003
#ifndef IS_ROVMCU	// MP101: hjulpulserna på PA3 med extern pull-up (R127), se pwm_esc.c
#define WHEELSPEED_PULLUP
// Vinkelgivare DIS QR30N-360 (0–5 V för 0–360°) på RX-kontakten (PA3) via
// spänningsdelare R1 = 12k (givare–S), R2 = 22k (S–GND). PA3 blir analog ingång
// i stället för servoutgång. Vinkeln = (U - CENTER) * DEG_PER_MV.
#define ANGLE_SENSOR_PA3
#define ANGLE_SENSOR_DIVIDER        ((12.0 + 22.0) / 22.0)
#else
// MP101: samma vinkelgivare på J30 stift 2 (analog in 1, PA4), jord på stift 5.
// Kortets egen spänningsdelare R132 = 20k, R141 = 10k.
#define ANGLE_SENSOR_J30
#define ANGLE_SENSOR_DIVIDER        ((20.0 + 10.0) / 10.0)
#endif	// IS_ROVMCU
// Vinkelgivaren oavsett kort: funktionerna (självcentrering, vändning, autopilotens
// bakbensstyrning) och kalibreringen. Bara själva ingången skiljer mellan korten.
#define ANGLE_SENSOR
#define ANGLE_SENSOR_CENTER_MV      2500.0	// givarens spänning rakt fram — TODO: kalibrera
#define ANGLE_SENSOR_DEG_PER_MV     0.072	// 360° / 5000 mV; byt tecken om vinkeln går åt fel håll
#define ANGLE_SENSOR_MIN_MV         100.0	// under detta: magneten saknas/givarfel
#define ANGLE_SENSOR_MAX_DEG        30.0	// styrvinkel vid fullt utslag (vinkel_hoger/vinkel_vanster)
#endif

#ifdef DRANGEN_GAMMAL
#define IS_DRANGEN
#define VESC_LEFT 28
#define VESC_RIGHT 36
#define VESC_STEERING 16
#endif

//#define IS_MACTRAC
#define UPDATE20250812

// MacTrac
// Steering Center: 210
// Valve: Low values: Turn right; high values: turn left
#ifdef IS_MACTRAC
#define HAS_HYDRAULIC_DRIVE			1
#define HAS_PWM_ESC                 1
#define WHEEL_SENSOR                1
#define SERVO_VESC_S1				178.0 // Left
#define SERVO_VESC_S2				240.0 // Right
#define USE_ADCONV_FOR_VIN
#define SERVO_VESC_HYDRAULIC
#define HYDRAULIC_HAS_SPEED_SENSOR
#define SERVO_VESC_ID				0
#define SERVO_VESC_INVERTED			0
//#define SERVO_VESC_DEADBAND_COMP    0.2
#define IS_F9_BOARD					1
#define ADDIO
#define CAN_ADDIO					1
#define SERVO_WRITE
#define SERVO_READ
#define MAX_RATIO                 2.0
#define MIN_RATIO                 0.5
#define MAX_RATIO_LOWSPEED        4.0
#define MIN_RATIO_LOWSPEED        0.25
#define LOWSPEED                  0.5
#endif


#ifdef IS_DRANGEN
//#define HAS_HYDRAULIC_DRIVE			1
#define SERVO_VESC_ID				0
#define VESC_ID				0
#define VOLTAGEFRACTION 1
#define SERVO_VESC_S1				180.7 // Left
#define SERVO_VESC_S2				237.7 // Right
#ifndef ROBANT_VIN_FROM_VESC
#define USE_ADCONV_FOR_VIN
#endif
#define SERVO_VESC_HYDRAULIC
#define HYDRAULIC_HAS_SPEED_SENSOR
#define SERVO_VESC_INVERTED			0
#define SERVO_VESC_DEADBAND_COMP    0.2
#define IS_F9_BOARD					1
#define IS_ALL_ELECTRIC             1
#define ANALOG_ANGLE
#define SERVO_WRITE                 1
#define SERVO_READ                  1
#define WHEEL_SENSOR                1
#define HAS_PWM_ESC                 1
#define STEERINGANGLE_MAX           25.0
//#define HAS_HYDRAULIC_DRIVE			1
//#define TACHOATCARD
#define MAX_RATIO                 999
#define MIN_RATIO                 0.001
#define MAX_RATIO_LOWSPEED        999
#define MIN_RATIO_LOWSPEED        0.001
#define LOWSPEED                  0.5
#endif

#ifdef CAN_ADDIO
#define FTR2_ANGLE                  1
#endif

// Differential steering
#ifndef VESC_LEFT
#define VESC_LEFT		0
#endif
#ifndef VESC_RIGHT
#define VESC_RIGHT	1
#endif

// VESC for steering
// ID of VESC for steering.
// -1: No steering VESC
#ifndef SERVO_VESC_ID
#define SERVO_VESC_ID				-1
#endif
/*
 * Angle should be increasing from S1 to S2 (possibly
 * passing 0). The steering mapping is done on top
 * of S1 and S2.
 */
#ifndef SERVO_VESC_S1
#define SERVO_VESC_S1				331.0
#endif
#ifndef SERVO_VESC_S2
#define SERVO_VESC_S2				30.0
#endif
#ifndef SERVO_VESC_P_GAIN
#define SERVO_VESC_P_GAIN			2.0
#endif
#ifndef SERVO_VESC_I_GAIN
#define SERVO_VESC_I_GAIN			1.0
#endif
#ifndef SERVO_VESC_D_GAIN
#define SERVO_VESC_D_GAIN			0.1
#endif
#ifndef SERVO_VESC_D_FILTER
#define SERVO_VESC_D_FILTER			0.05
#endif
#ifndef SERVO_VESC_INVERTED
#define SERVO_VESC_INVERTED			0
#endif
#ifndef SERVO_VESC_ANGLE_INVERTED
#define SERVO_VESC_ANGLE_INVERTED	0
#endif
#ifndef SERVO_VESC_DEADBAND_COMP
#define SERVO_VESC_DEADBAND_COMP	0.0 // Range 0 - 1
#endif

// Ublox settings
#ifndef UBLOX_EN
#define UBLOX_EN					1
#endif
#ifndef UBLOX_USE_PPS
#define UBLOX_USE_PPS				1
#endif

// External PPS signal for accurate time synchronization and delay compensation on PD4.
#ifndef GPS_EXT_PPS
#define GPS_EXT_PPS					0
#endif

// CAN settings
#define CAN_EN_DW					1

// Log configuration to enable. Choose one only.
//#define LOG_EN_CARREL
//#define LOG_EN_ITRANSIT

// General settings
#define ID_ALL						255
#define ID_VEHICLE_CLIENT				254 // Packet for vehicle client only
#ifndef VESC_ID
#define VESC_ID						ID_ALL // id, or ID_ALL for any VESC (not used in diff steering mode)
#endif
#define ID_MOTE						254 // If the packet is for the mote and not to be forwarded in mote mode

// vehicle parameters
#ifndef BOARD_YAW_ROT
#define BOARD_YAW_ROT				-90.0
#endif

// Servo settings
#define SERVO_OUT_RATE_HZ			50
#define SERVO_OUT_PULSE_MIN_US		1000
#define SERVO_OUT_PULSE_MAX_US		2000

// Autopilot settings
#define AP_ROUTE_SIZE				2000

// Board-dependent settings
#ifdef IS_ROVMCU
#define UBLOX_IS_F9P                 1
#define LED_RED_GPIO                 GPIOC
#define LED_RED_PIN                  11
#define LED_GREEN_GPIO               GPIOC
#define LED_GREEN_PIN                10
#define CAN1_RX_GPIO                 GPIOB
#define CAN1_RX_PIN                  8
#define CAN1_TX_GPIO                 GPIOB
#define CAN1_TX_PIN                  9
#define HAS_BMI160                   0
#define HAS_BMI270                   1
#define HAS_ID_SW                    0
#define PWR_5V_R1                    20000.0
#define PWR_5V_R2                    10000.0
// MP101 has no populated battery divider. Keep battery vin on the existing
// VESC/CAN telemetry path; PC1/IN11 measures the regulated 5 V rail only.
#ifdef USE_ADCONV_FOR_VIN
#undef USE_ADCONV_FOR_VIN
#endif
#elif IS_F9_BOARD
#define UBLOX_IS_F9P				1
#define LED_RED_GPIO				GPIOC
#define LED_RED_PIN					10
#define LED_GREEN_GPIO				GPIOC
#define LED_GREEN_PIN				11
#define CAN1_RX_GPIO				GPIOB
#define CAN1_RX_PIN					8
#define CAN1_TX_GPIO				GPIOB
#define CAN1_TX_PIN					9
#define HAS_BMI160					1
#define HAS_ID_SW					0
#define VIN_R1						39000.0
#define VIN_R2						2200.0
#else
//#define UBLOX_IS_F9P				0
#define LED_RED_GPIO				GPIOE
#define LED_RED_PIN					0
#define LED_GREEN_GPIO				GPIOE
#define LED_GREEN_PIN				1
#define CAN1_RX_GPIO				GPIOD
#define CAN1_RX_PIN					0
#define CAN1_TX_GPIO				GPIOD
#define CAN1_TX_PIN					1
#define HAS_BMI160					0
#define HAS_ID_SW					1
#define VIN_R1						10000.0
#define VIN_R2						1500.0
#endif

#ifndef HAS_BMI270
#define HAS_BMI270					0
#endif
#if HAS_BMI160 && HAS_BMI270
#error "Select only one IMU driver"
#endif

#ifndef M_PI
#define M_PI						D(3.14159265358979323846)
#endif
// Global variables
extern MAIN_CONFIG main_config;
extern int main_id;

// Functions
void conf_general_init(void);
void conf_general_get_default_main_config(MAIN_CONFIG *conf);
void conf_general_read_main_conf(MAIN_CONFIG *conf);
void conf_general_sanitize_main_config(MAIN_CONFIG *conf);
bool conf_general_store_main_config(MAIN_CONFIG *conf);
bool conf_general_autocentrering(void);
bool conf_general_store_autocentrering(bool on);
bool conf_general_diff_matt(float *hjulbas, float *sparvidd);
bool conf_general_store_diff_matt(float hjulbas, float sparvidd);
bool conf_general_diff_apfart(float *ms_per_duty);
bool conf_general_store_diff_apfart(float ms_per_duty);

#endif /* CONF_GENERAL_H_ */
