/*
	Förfluten tid utan överslag (firmware 30.33)

	ChibiOS 3.0.5 räknar ST2MS(n) som (n * 1000 + 9999) / 10000 i 32 bitar. Vid 10 kHz
	systick slår multiplikationen över när n > 4 294 967 tick, alltså efter 429,5 s, och
	värdet börjar om nära 0. `ST2MS(chVTTimeElapsedSinceX(t)) > N` blir då falskt en stund
	var 7:e minut (gasrampen rampade mot ett gammalt mål, granskningen 2026-11-24 K1).

	Här delas i stället ned först (samma sätt som ms_sedan() i generator.c, 30.32), så
	det räcker till systickens eget omslag (2^32 tick = 4,97 dygn vid 10 kHz).
	Jämförelser kan också skrivas `chVTTimeElapsedSinceX(t) > MS2ST(N)`, som alltid har
	varit rätt.
 */

#ifndef TID_H_
#define TID_H_

#include "ch.h"
#include <stdint.h>

#if (CH_CFG_ST_FREQUENCY % 1000) != 0
#error "tid.h kräver en systick som är en multipel av 1 kHz"
#endif

/** Systick (tick) till millisekunder, utan överslag. */
static inline uint32_t tid_st_till_ms(systime_t st) {
	return (uint32_t)(st / (systime_t)(CH_CFG_ST_FREQUENCY / 1000));
}

/** Millisekunder sedan t. */
static inline uint32_t tid_ms_sedan(systime_t t) {
	return tid_st_till_ms(chVTTimeElapsedSinceX(t));
}

/** Sekunder sedan t, med full upplösning. */
static inline float tid_s_sedan(systime_t t) {
	return (float)chVTTimeElapsedSinceX(t) / (float)CH_CFG_ST_FREQUENCY;
}

#endif /* TID_H_ */
