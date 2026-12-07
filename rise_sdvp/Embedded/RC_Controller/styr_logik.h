/*
	Vinkelstyrningens dödband och "står på målet" (firmware 30.33), ren logik som
	används av styr_position.c och provas på datorn (host_test/autopilot).

	Granskningen 2026-11-24 H1: när styrningen stod på målet (settled) släpptes läget bara
	om målet hoppade mer än 0,5° från FÖREGÅENDE mål. Autopilotens mål ändras 100 gånger
	per sekund i små steg, så det hände aldrig, och målet kunde glida upp till
	återstartsgränsen (3°) innan styrningen rörde sig. Glappet gav självsvängning (vingel).
	Nu jämförs med målet när styrningen ställde sig (settle_mal), och autopiloten har ett
	eget, mindre dödband.
 */

#ifndef STYR_LOGIK_H_
#define STYR_LOGIK_H_

#include <math.h>
#include <stdbool.h>

#define STYR_STA		0	// står på målet: håll stilla
#define STYR_NADD		1	// nådde målet just nu (inom dödbandet)
#define STYR_KOR		2	// kör mot målet

/* Nytt mål: ska "står på målet" släppas? Jämförs med målet när styrningen ställde sig. */
static inline bool styr_slapp(float nytt_mal, float settle_mal, float slapp_deg) {
	return fabsf(nytt_mal - settle_mal) > slapp_deg;
}

/*
 * Ett steg: står den på målet och felet är under återstartsgränsen -> STYR_STA. Inom
 * dödbandet -> STYR_NADD (och settled sätts, med settle_mal = målet). Annars STYR_KOR.
 */
static inline int styr_steg(bool *settled, float *settle_mal, float mal, float vinkel,
		float dodband_deg, float aterstart_deg) {
	const float err = mal - vinkel;
	if (*settled && fabsf(err) < aterstart_deg) {
		return STYR_STA;
	}
	*settled = false;
	if (fabsf(err) < dodband_deg) {
		*settled = true;
		*settle_mal = mal;
		return STYR_NADD;
	}
	return STYR_KOR;
}

#endif /* STYR_LOGIK_H_ */
