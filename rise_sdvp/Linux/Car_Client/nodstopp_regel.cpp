#include "nodstopp_regel.h"

#include <QString>

namespace {
const quint8 C_TERMINAL_CMD = 1;
const quint8 C_AP_SET_ACTIVE = 59;
const quint8 C_EMERGENCY_STOP = 76;
const quint8 C_IO_BOARD_SET_PWM_DUTY = 86;
const quint8 C_IO_BOARD_SET_VALVE = 87;
const quint8 C_HYDRAULIC_MOVE = 88;
const quint8 C_RC_CONTROL = 121;
const quint8 C_SET_SERVO_DIRECT = 122;
const quint8 C_RC_CONTROL_ADV = 125;
const quint8 C_STATE_CONTROL_ENABLE = 132;
const quint8 C_STATE_CONTROL_TARGET = 133;
const quint8 C_TEST_SPIN_VESC = 142;   // provsnurr från Robotstyrning (firmware 30.4)
const quint8 C_GENERATOR = 152;        // elverket: [op] 1 start, 2 stopp, 3 auto på, 5 nödstopp
const quint8 AKTIVITET_FART = 10;
const quint8 RC_MODE_CURRENT_BRAKE = 3;

qint32 int32At(const QByteArray &d, int ind)
{
    return (qint32)(((quint32)(quint8)d[ind] << 24) | ((quint32)(quint8)d[ind + 1] << 16) |
                    ((quint32)(quint8)d[ind + 2] << 8) | (quint32)(quint8)d[ind + 3]);
}
}

NsBedomning nsBedom(const QByteArray &pkt)
{
    NsBedomning b;
    if (pkt.size() < 2) {
        return b;
    }

    switch ((quint8)pkt[1]) {
    case C_AP_SET_ACTIVE:
        b.stopp = pkt.size() >= 3 && pkt[2] == 0;
        b.korning = !b.stopp;
        break;
    case C_RC_CONTROL_ADV:
        // Bara "fart = 0" är stopp. Styrning och övriga aktiviteter kan röra roboten.
        b.stopp = pkt.size() >= 7 && (quint8)pkt[2] == AKTIVITET_FART && int32At(pkt, 3) == 0;
        b.korning = !b.stopp;
        break;
    case C_RC_CONTROL:
        // RControlStations Stopp skickar broms här, men kommandot styr även hjulen rakt.
        b.stopp = pkt.size() >= 7 && ((quint8)pkt[2] == RC_MODE_CURRENT_BRAKE || int32At(pkt, 3) == 0);
        b.korning = true;
        break;
    case C_EMERGENCY_STOP:
        // [id][76] stoppar bara (skickas också automatiskt); [id][76][1] är ÅTERSTÄLL.
        b.stopp = true;
        b.aterstall = pkt.size() >= 3 && (quint8)pkt[2] == NS_ATERSTALL_FLAGGA;
        break;
    case C_IO_BOARD_SET_PWM_DUTY:
    case C_IO_BOARD_SET_VALVE:
    case C_HYDRAULIC_MOVE:
    case C_SET_SERVO_DIRECT:
    case C_STATE_CONTROL_ENABLE:
    case C_STATE_CONTROL_TARGET:
    case C_TEST_SPIN_VESC:
        b.korning = true;
        break;
    case C_GENERATOR:
        // Elverket: start och automatik kan starta motorn, status/stopp är ofarligt.
        b.korning = pkt.size() >= 3 && ((quint8)pkt[2] == 1 || (quint8)pkt[2] == 3);
        b.stopp = pkt.size() >= 3 && ((quint8)pkt[2] == 2 || (quint8)pkt[2] == 5);
        break;
    case C_TERMINAL_CMD: {
        // Samma sak skriven i terminalen: "gen start" / "gen auto pa".
        const QString t = QString::fromLatin1(pkt.mid(2)).simplified().toLower();
        b.korning = t.startsWith("gen start") || t.startsWith("gen auto pa");
    } break;
    default:
        break;
    }
    return b;
}

NsUtfall nsSparr(NsSparrLage lage, const QByteArray &pkt)
{
    NsUtfall u;
    if (lage == NsSparrLage::Ok) {
        return u;
    }
    const NsBedomning b = nsBedom(pkt);
    u.slapp = lage == NsSparrLage::Sparrad && b.aterstall;
    u.sparras = b.korning;
    return u;
}

bool nsAnnanStopp(bool &stoppad, const QByteArray &pkt)
{
    if (!stoppad) {
        return false;
    }
    const NsBedomning b = nsBedom(pkt);
    if (b.aterstall) {
        stoppad = false;
        return false;
    }
    return b.korning;
}

QByteArray nsUtanAterstall(const QByteArray &pkt)
{
    if (pkt.size() >= 3 && (quint8)pkt[1] == C_EMERGENCY_STOP) {
        return pkt.left(2);
    }
    return pkt;
}

quint8 nsVarstLage(quint8 a, quint8 b)
{
    auto allvar = [](quint8 l) {
        switch (l) {
        case 0: return 0;
        case 2: return 1;
        case 1: return 2;
        default: return 3;
        }
    };
    auto lage = [](int allv) -> quint8 { return allv == 0 ? 0 : allv == 1 ? 2 : allv == 2 ? 1 : 3; };
    return lage(qMax(allvar(a), allvar(b)));
}
