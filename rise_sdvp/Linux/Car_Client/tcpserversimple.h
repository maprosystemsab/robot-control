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

#ifndef TCPSERVERSIMPLE_H
#define TCPSERVERSIMPLE_H

#include <QObject>
#include <QTcpServer>
#include <QTcpSocket>
#include <QLocalSocket>
#include <QList>
#include <QTimer>
#include "packet.h"

class TcpServerSimple : public QObject
{
    Q_OBJECT
public:
    explicit TcpServerSimple(QObject *parent = 0);
    bool startServer(int port, QHostAddress addr = QHostAddress::Any);
    void stopServer();
    bool sendData(const QByteArray &data);
    QString errorString();
    Packet *packet();
    bool usePacket() const;
    void setUsePacket(bool usePacket);
    bool isClientConnected() const;
    void dropClient();
    // Bil-ID i stoppkanalens meddelanden (255 tills Car_Client vet sitt ID).
    void setBilId(quint8 id) { mBilId = id; }
    int antalStoppklienter() const { return mStoppklienter.size(); }

signals:
    void dataRx(const QByteArray &data);
    void connectionChanged(bool connected, QString address);
    // ÅTERSTÄLL/STOPP (76) från en klient som inte styr (stoppkanalen, A6).
    void stoppFranAnnan(QByteArray packet, QString address);

public slots:
    void newTcpConnection();
    void tcpInputDisconnected();
    void tcpInputDataAvailable();
    void tcpInputError(QAbstractSocket::SocketError socketError);
    void dataToSend(QByteArray &data);

private:
    QTcpServer *mTcpServer;
    QTcpSocket *mTcpSocket;
    Packet *mPacket;
    bool mUsePacket;
    bool mRos2Pa;
    QLocalSocket *mRos2Socket;

    void sendMessageToRos2(const QByteArray& data);
    void enableKeepalive(QTcpSocket *socket);
    void dropSocket(QTcpSocket *socket);

    // Stoppkanalen (riskanalysen F10, åtgärd A6 2026-12-05), se tcpserversimple.cpp.
    QList<QTcpSocket*> mStoppklienter;
    QTimer *mStoppPaminnelse;
    quint8 mBilId = 255;
    void laggTillStoppklient(QTcpSocket *socket);
    void slappStoppklient(QTcpSocket *socket);
    void slappAllaStoppklienter();
    void paminnStoppklient(QTcpSocket *socket);

};

#endif // TCPSERVERSIMPLE_H
