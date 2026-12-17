/*
 * Schnittstelle fuer RustyBusylight-Module (ABI-Version 1).
 *
 * Ein Modul ist eine DLL im Ordner "plugins" neben rustybusylight-tray.exe. Sie exportiert die vier
 * Pflicht-Funktionen am Ende dieser Datei und meldet dem Hauptprogramm ueber host->set_state ihren
 * Zustand. Das Hauptprogramm zeigt den hoechstrangigen Zustand aller Module:
 * IN_CALL > RINGING > MEDIA > IDLE.
 */
#ifndef RUSTYBUSYLIGHT_PLUGIN_H
#define RUSTYBUSYLIGHT_PLUGIN_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RUSTYBUSYLIGHT_PLUGIN_ABI 1u

#define RUSTYBUSYLIGHT_STATE_IDLE    0u /* nichts los, kein Beitrag zum Licht */
#define RUSTYBUSYLIGHT_STATE_RINGING 1u /* eingehender Anruf klingelt */
#define RUSTYBUSYLIGHT_STATE_IN_CALL 2u /* Gespraech/Meeting laeuft */
#define RUSTYBUSYLIGHT_STATE_MEDIA   3u /* Medienwiedergabe laeuft */

/*
 * Wird dem Modul beim Start uebergeben. Der Zeiger und alles, worauf er verweist, bleibt gueltig,
 * bis rustybusylight_plugin_stop zurueckgekehrt ist. set_state und log duerfen von jedem Thread aus
 * aufgerufen werden.
 */
typedef struct RustyBusylightHost {
    uint32_t abi_version;                                       /* RUSTYBUSYLIGHT_PLUGIN_ABI des Hauptprogramms */
    void *ctx;                                                  /* unveraendert zurueckgeben */
    void (*set_state)(void *ctx, uint32_t state);               /* RUSTYBUSYLIGHT_STATE_* */
    void (*log)(void *ctx, const uint8_t *utf8, size_t len);    /* eine Log-Zeile, ohne Nullterminierung */
    const uint8_t *data_dir;                                    /* Datenordner (UTF-8) fuer eigene Konfiguration */
    size_t data_dir_len;
} RustyBusylightHost;

/* Muss RUSTYBUSYLIGHT_PLUGIN_ABI liefern; sonst wird das Modul nicht geladen. */
__declspec(dllexport) uint32_t rustybusylight_plugin_abi(void);

/* Anzeigename (UTF-8, nullterminiert); muss so lange gueltig bleiben wie die DLL geladen ist. */
__declspec(dllexport) const char *rustybusylight_plugin_name(void);

/* Startet das Modul. Rueckgabe 0 = Erfolg. Kann nach einem Stop erneut aufgerufen werden. */
__declspec(dllexport) int32_t rustybusylight_plugin_start(const RustyBusylightHost *host);

/*
 * Stoppt das Modul. Muss alle eigenen Threads beenden und auf ihr Ende warten; nach der Rueckkehr
 * darf host nicht mehr benutzt werden.
 */
__declspec(dllexport) void rustybusylight_plugin_stop(void);

/*
 * FREIWILLIG - nur fuer Module, die die Medienwiedergabe anhalten koennen. Ist der Export vorhanden,
 * zeigt das Hauptprogramm den Schalter "Medien bei Anruf pausieren". pause != 0: es klingelt oder ein
 * Gespraech laeuft, laufende Wiedergabe pausieren; pause == 0: selbst pausierte Wiedergabe
 * fortsetzen. Wird nur bei laufendem Modul und nur bei einem Wechsel aufgerufen (nach dem Start gilt
 * 0) und muss sofort zurueckkehren. Beim Stop setzt das Modul von sich aus alles fort.
 */
__declspec(dllexport) void rustybusylight_plugin_pause_media(uint32_t pause);

#ifdef __cplusplus
}
#endif

#endif /* RUSTYBUSYLIGHT_PLUGIN_H */
