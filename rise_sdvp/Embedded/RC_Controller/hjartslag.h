/*
	Vilka kommandon som nollställer heartbeat (firmware 30.33)

	Heartbeat (heartbeat_maxtime, timeout.c) ska mäta att FÖRAREN är kvar, inte att
	något på roboten pratar med kortet. Förut nollställde ca 30 kommandon den, bland
	annat Car_Clients `set_id_quiet` (terminalkommando var 2:a sekund), CMD_GET_STATE och
	CMD_SET_MS_TODAY. Då slog heartbeat aldrig till när 4G/WireGuard dog medan
	autopiloten körde (granskningen 2026-11-24 K4).

	Nu nollställer bara förarens kommandon:
	  - CMD_HEARTBEAT (89): RControlStation skickar det var 300:e ms till varje ansluten
	    bil (sedan länge, fw >= 20), och Car_Client skickar det vidare.
	  - körkommandon: CMD_RC_CONTROL, CMD_RC_CONTROL_ADV (dosan, robotd 10 ggr/s under
	    körning), CMD_AP_SET_ACTIVE, CMD_SET_SERVO_DIRECT, CMD_HYDRAULIC_MOVE,
	    CMD_STATE_CONTROL_ENABLE/TARGET.
	Allt annat (tillstånd, terminal, inställningar, rutter, ENU, RTCM, tid, VESC-
	vidarebefordran, vinkelgivaren, elverket) nollställer inte.
 */

#ifndef HJARTSLAG_H_
#define HJARTSLAG_H_

#include <stdbool.h>
#include <stdint.h>
#include "datatypes.h"

static inline bool hjartslag_nollstaller(uint8_t packet_id) {
	switch (packet_id) {
	case CMD_HEARTBEAT:
	case CMD_RC_CONTROL:
	case CMD_RC_CONTROL_ADV:
	case CMD_AP_SET_ACTIVE:
	case CMD_SET_SERVO_DIRECT:
	case CMD_HYDRAULIC_MOVE:
	case CMD_STATE_CONTROL_ENABLE:
	case CMD_STATE_CONTROL_TARGET:
		return true;
	default:
		return false;
	}
}

#endif /* HJARTSLAG_H_ */
