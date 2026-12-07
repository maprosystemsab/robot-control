# Prov för Car_Clients nödstoppsregler och stoppkanalen (riskanalysen FMV, A1/A5/A6, 2026-12-05).
#   cd prov && qmake6 && make && ./prov
QT += core network
QT -= gui
CONFIG += console c++17
CONFIG -= app_bundle
TARGET = prov
INCLUDEPATH += ..
SOURCES += prov.cpp ../nodstopp_regel.cpp ../tcpserversimple.cpp ../packet.cpp
HEADERS += ../nodstopp_regel.h ../tcpserversimple.h ../packet.h
