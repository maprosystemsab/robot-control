/*
	Autopilotens geometri (firmware 30.33): skärning cirkel/segment och valet av
	målpunkt (pure pursuit). Ren C utan ChibiOS, så att den kan provas på datorn
	(host_test/autopilot).
 */

#ifndef AP_GEOMETRI_H_
#define AP_GEOMETRI_H_

#include <stdbool.h>
#include "datatypes.h"

/*
 * Skärningar mellan cirkeln (cx, cy, rad) och segmentet p1-p2. Returnerar 0, 1 eller 2.
 * Vid två skärningar är int1 den som ligger närmast p2 (mest framsteg längs banan).
 * Skärningen räknas på parametern t (0 <= t <= 1) längs segmentet; förut jämfördes x/y
 * mot en begränsningsruta, och nästan lodräta/vågräta segment kunde tappa skärningen på
 * grund av avrundning (granskningen 2026-11-24 L5).
 */
int apg_cirkel_segment(float cx, float cy, float rad,
		const ROUTE_POINT *p1, const ROUTE_POINT *p2,
		ROUTE_POINT *int1, ROUTE_POINT *int2);

/* Närmaste punkt på segmentet p1-p2 till (px, py), och avståndet dit. */
float apg_narmast_pa_segment(const ROUTE_POINT *p1, const ROUTE_POINT *p2,
		float px, float py, ROUTE_POINT *res);

typedef struct {
	bool hittad;		// någon skärning hittades
	int seg;			// segmentet (0 = närmaste) där målpunkten ligger
	ROUTE_POINT mal;	// målpunkten
	bool slutet_inne;	// alla segmentslut fram till banans slut ligger inne i cirkeln
} APG_MAL;

/*
 * Pure pursuit: välj målpunkt. p[0..nseg] är punkterna i fönstret, p[0]-p[1] är
 * segmentet närmast fordonet. Segmenten gås i ordning; den första skärningen på ett
 * segment vars slut ligger UTANFÖR cirkeln används, och sedan letas inte längre fram.
 * Förut användes den sista skärningen inom 8 punkter, så när grannraden låg närmare än
 * tittavståndet genade roboten dit mitt på raden (granskningen 2026-11-24 K3).
 * sista_ar_slut: p[nseg] är banans sista punkt (ingen upprepning).
 */
void apg_valj_mal(const ROUTE_POINT *const *p, int nseg, float cx, float cy, float rad,
		bool sista_ar_slut, APG_MAL *res);

/*
 * Målpunkt när banans slut ligger inne i cirkeln: på förlängningen av sista segmentet,
 * så att styrningen fortsätter rakt i stället för att sikta på en punkt som kommer allt
 * närmare (styrvinkeln blir orolig när avståndet går mot noll).
 */
void apg_mal_efter_slutet(const ROUTE_POINT *forra, const ROUTE_POINT *sista,
		float cx, float cy, float rad, ROUTE_POINT *res);

/*
 * Har fordonet passerat banans sista punkt? Sant när fordonet ligger bortom sista punkten
 * i sista segmentets riktning, eller närmare än `nara` meter (granskningen M1: förut
 * slutade autopiloten redan ett tittavstånd före slutet).
 */
bool apg_slutet_passerat(const ROUTE_POINT *forra, const ROUTE_POINT *sista,
		float cx, float cy, float nara);

#endif /* AP_GEOMETRI_H_ */
