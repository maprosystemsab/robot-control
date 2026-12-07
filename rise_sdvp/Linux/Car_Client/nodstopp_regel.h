/*
    Nödstoppets regler för kommandon från klienterna (RControlStation, robotd), utan
    Qt-objekt så att de går att prova för sig (prov/nodstopp_regel).

    - stopp:    kommandot betyder "stå still" (fart 0, autopilot av, broms, 76, elverk stopp)
    - korning:  kommandot kan få roboten att röra sig (fart, styrning, hydraulik, autopilot på,
                elverk start/automatik på)
    - aterstall: ÅTERSTÄLL efter ett nödstopp, CMD_EMERGENCY_STOP med flaggan 1 ([id][76][1]).
                Sedan 2026-12-05 (riskanalysen F2, åtgärd A1) är det det ENDA som släpper
                spärren när knappen är ute. Förut släppte vilket stoppkommando som helst, och
                sådana skickas hela tiden i vila (spaken i mitten). Ett vanligt [id][76] släpper
                inte heller: det skickas automatiskt (Car_Client medan knappen är intryckt,
                SentinAnt, stoppkanalen). Bara föraren över TCP kan återställa: från UDP och
                stoppklienter tas flaggan bort (nsUtanAterstall).
 */
#ifndef NODSTOPP_REGEL_H
#define NODSTOPP_REGEL_H

#include <QByteArray>

struct NsBedomning {
    bool stopp = false;
    bool korning = false;
    bool aterstall = false;
};

const quint8 NS_ATERSTALL_FLAGGA = 1;

// pkt = [id][kommando][data...] som det kom från klienten.
NsBedomning nsBedom(const QByteArray &pkt);

// Samma paket utan ÅTERSTÄLL-flaggan: [id][76][1] blir [id][76] (bara stopp), allt annat orört.
QByteArray nsUtanAterstall(const QByteArray &pkt);

enum class NsSparrLage { Ok, Intryckt, Sparrad, Fel };

struct NsUtfall {
    bool sparras = false;   // kommandot skickas inte vidare till styrkortet
    bool slapp = false;     // spärren släpps (läget blir OK)
};

// Vad spärren gör med ett kommando från föraren i läget `lage`: körning spärras i alla lägen
// utom OK, stoppkommandon går igenom, och bara ÅTERSTÄLL (76) med knappen ute släpper.
NsUtfall nsSparr(NsSparrLage lage, const QByteArray &pkt);

// Stoppet från stoppkanalen (A6): medan `stoppad` spärras körning; förarens ÅTERSTÄLL (76)
// nollställer `stoppad`. Returnerar om kommandot spärras.
bool nsAnnanStopp(bool &stoppad, const QByteArray &pkt);

// Det värsta av två nödstoppslägen i paket 143 (0 ok, 1 intryckt, 2 spärrad, 3 fel; okänt =
// fel). Car_Client skickar ETT 143 till klienterna: sitt eget läge ihop med firmwarens (DI1).
quint8 nsVarstLage(quint8 a, quint8 b);

// Kommandot som Car_Client skickar till en klient som bara får stoppa (en annan dator styr):
// [id][148][1]. Se TcpServerSimple (riskanalysen F10, åtgärd A6).
const quint8 NS_CMD_STOPPKANAL = 148;

#endif // NODSTOPP_REGEL_H
