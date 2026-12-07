/*
	Copyright 2016 Benjamin Vedder	benjamin@vedder.se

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

#include "timeout.h"
#include "bldc_interface.h"
#include "autopilot.h"
#include "conf_general.h"
#include "pos.h"
#include "motor_control.h"
#include "commands.h"
#include <math.h>

// Private variables
static volatile systime_t m_timeout_msec;
static volatile systime_t m_last_update_time;
static volatile float m_timeout_brake_current;
static volatile bool m_has_timeout;

// Threads
static THD_WORKING_AREA(timeout_thread_wa, 1024);	// 30.25: anropar motor_rc_adv och printf
static THD_FUNCTION(timeout_thread, arg);

/**
 * Heartbeat i inställningarna (heartbeat_maxtime) är i sekunder, som i
 * RControlStation ("s"). Förut användes talet direkt som millisekunder, så
 * standardvärdet 3 gav 3 ms och stängde av autopiloten hela tiden.
 *
 * 31.5 (riskanalysen F3, åtgärd A4 2026-12-05): tiden hålls inom 0,5–3 s och vakten
 * kan inte längre stängas av. 0 (förut "av"), negativt eller trasigt ger grundvärdet
 * 1,0 s. Golvet är 0,5 s eftersom RControlStation och robotd skickar CMD_HEARTBEAT var
 * 300:e ms. Inställningen sparas som den skrivits; det är tiden som används som begränsas.
 */
systime_t timeout_heartbeat_ms(float seconds) {
	if (isnan(seconds) || seconds <= 0.0f) {
		seconds = 1.0f;
	} else if (seconds < 0.5f) {
		seconds = 0.5f;
	} else if (seconds > 3.0f) {
		seconds = 3.0f;
	}
	return (systime_t)(seconds * 1000.0f + 0.5f);
}

void timeout_init(void) {
//	m_timeout_msec = 2000;
	m_timeout_msec = timeout_heartbeat_ms(main_config.vehicle.heartbeat_maxtime);
	m_last_update_time = 0;
	m_timeout_brake_current = 0.0;
	m_has_timeout = false;

	chThdCreateStatic(timeout_thread_wa, sizeof(timeout_thread_wa), NORMALPRIO, timeout_thread, NULL);
}

void timeout_configure(systime_t timeout, float brake_current) {
	m_timeout_msec = timeout;
	m_timeout_brake_current = brake_current;
}

void timeout_reset(void) {
	m_last_update_time = chVTGetSystemTime();
}

bool timeout_has_timeout(void) {
	return m_has_timeout;
}

systime_t timeout_get_timeout_msec(void) {
	return m_timeout_msec;
}

float timeout_get_brake_current(void) {
	return m_timeout_brake_current;
}

static THD_FUNCTION(timeout_thread, arg) {
	(void)arg;

	chRegSetThreadName("Timeout");

	for(;;) {
		if (m_timeout_msec != 0 && chVTTimeElapsedSinceX(m_last_update_time) > MS2ST(m_timeout_msec)) {
#if MAIN_MODE == MAIN_MODE_VEHICLE
			if (!m_has_timeout) {
				// Firmware 30.25: när heartbeat löser ut nollas även manuell gas
				// och vändning, som vid nödstopp. 30.33 (granskningen H2/M2): samma
				// direkta stopp som nödstoppet (motor_nodstopp: vändning, sidor utan ramp,
				// styrmotorn), och bromsen går till båda drivmotorerna under lås i stället
				// för till den VESC som råkade vara vald (bara en sida bromsade: gir).
				// Utskriften bara när något körde (robotd i vila skickar dosans nolla en
				// gång per sekund, och heartbeat kan då slå till utan att något körde).
				const bool korde = autopilot_is_active() || motor_kor();
				motor_nodstopp();
				if (korde) {
					commands_printf("Heartbeat: inga förarkommandon på %u ms, allt stoppat och autopilot av",
							(unsigned int)m_timeout_msec);
				}
			}
			autopilot_set_active(false);
			if (!main_config.vehicle.disable_motor && fabsf(pos_get_speed() * 3.6) > 2.0) {
				motor_broms(m_timeout_brake_current);
			}
#endif
			m_has_timeout = true;
		} else {
			m_has_timeout = false;
		}

		chThdSleepMilliseconds(10);
	}
}
