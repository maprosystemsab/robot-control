/*
	Autopilotens geometri (firmware 30.33), se ap_geometri.h.
 */

#include "ap_geometri.h"
#include <math.h>
#include <string.h>

static float avst(float x1, float y1, float x2, float y2) {
	const float dx = x2 - x1;
	const float dy = y2 - y1;
	return sqrtf(dx * dx + dy * dy);
}

int apg_cirkel_segment(float cx, float cy, float rad,
		const ROUTE_POINT *p1, const ROUTE_POINT *p2,
		ROUTE_POINT *int1, ROUTE_POINT *int2) {
	const float dx = p2->px - p1->px;
	const float dy = p2->py - p1->py;
	const float a = dx * dx + dy * dy;
	const float b = 2.0f * (dx * (p1->px - cx) + dy * (p1->py - cy));
	const float c = (p1->px - cx) * (p1->px - cx) + (p1->py - cy) * (p1->py - cy) - rad * rad;
	const float det = b * b - 4.0f * a * c;

	if (a <= 1e-6f || det < 0.0f) {
		return 0;
	}

	const float r = sqrtf(det);
	// t1 >= t2: t1 ligger längst fram på segmentet
	const float t1 = (-b + r) / (2.0f * a);
	const float t2 = (-b - r) / (2.0f * a);

	int n = 0;
	ROUTE_POINT res[2];
	const float ts[2] = {t1, t2};
	for (int i = 0;i < 2;i++) {
		if (ts[i] >= 0.0f && ts[i] <= 1.0f) {
			if (n == 1 && det == 0.0f) {
				break;	// tangent: en skärning
			}
			memset(&res[n], 0, sizeof(ROUTE_POINT));
			res[n].px = p1->px + ts[i] * dx;
			res[n].py = p1->py + ts[i] * dy;
			n++;
		}
	}

	if (n >= 1) {
		*int1 = res[0];
	}
	if (n == 2) {
		*int2 = res[1];
	}
	return n;
}

float apg_narmast_pa_segment(const ROUTE_POINT *p1, const ROUTE_POINT *p2,
		float px, float py, ROUTE_POINT *res) {
	const float dx = p2->px - p1->px;
	const float dy = p2->py - p1->py;
	const float ab2 = dx * dx + dy * dy;
	float t = 0.0f;
	if (ab2 > 1e-6f) {
		t = ((px - p1->px) * dx + (py - p1->py) * dy) / ab2;
	}
	if (t < 0.0f) {
		t = 0.0f;
	} else if (t > 1.0f) {
		t = 1.0f;
	}
	memset(res, 0, sizeof(ROUTE_POINT));
	res->px = p1->px + dx * t;
	res->py = p1->py + dy * t;
	return avst(res->px, res->py, px, py);
}

void apg_valj_mal(const ROUTE_POINT *const *p, int nseg, float cx, float cy, float rad,
		bool sista_ar_slut, APG_MAL *res) {
	memset(res, 0, sizeof(APG_MAL));
	res->seg = -1;

	bool alla_slut_inne = true;
	for (int s = 0;s < nseg;s++) {
		ROUTE_POINT i1, i2;
		const int n = apg_cirkel_segment(cx, cy, rad, p[s], p[s + 1], &i1, &i2);
		if (n > 0) {
			// Vid två skärningar är i1 den som ligger längst fram på segmentet.
			res->hittad = true;
			res->seg = s;
			res->mal = i1;
		}

		if (avst(p[s + 1]->px, p[s + 1]->py, cx, cy) > rad) {
			// Segmentet går ut ur cirkeln: här ligger målet (eller ingenstans, om
			// fordonet är långt från banan). Längre fram letas inte.
			alla_slut_inne = false;
			break;
		}
	}

	res->slutet_inne = sista_ar_slut && alla_slut_inne && nseg > 0;
}

void apg_mal_efter_slutet(const ROUTE_POINT *forra, const ROUTE_POINT *sista,
		float cx, float cy, float rad, ROUTE_POINT *res) {
	*res = *sista;
	float dx = sista->px - forra->px;
	float dy = sista->py - forra->py;
	const float len = sqrtf(dx * dx + dy * dy);
	if (len < 1e-3f) {
		return;
	}
	dx /= len;
	dy /= len;
	float kvar = rad - avst(sista->px, sista->py, cx, cy);
	if (kvar < 0.0f) {
		kvar = 0.0f;
	}
	res->px = sista->px + dx * kvar;
	res->py = sista->py + dy * kvar;
}

bool apg_slutet_passerat(const ROUTE_POINT *forra, const ROUTE_POINT *sista,
		float cx, float cy, float nara) {
	if (avst(sista->px, sista->py, cx, cy) < nara) {
		return true;
	}
	const float dx = sista->px - forra->px;
	const float dy = sista->py - forra->py;
	if (dx * dx + dy * dy < 1e-6f) {
		return false;
	}
	// Fordonets läge räknat från sista punkten, projicerat på sista segmentets riktning.
	return (cx - sista->px) * dx + (cy - sista->py) * dy > 0.0f;
}
