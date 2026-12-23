#ifndef POLAR_STATION_DESKTOP_CLIENT_H
#define POLAR_STATION_DESKTOP_CLIENT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Stages: 1 entry, 2 window presented, 3 focus requested, 4 focus acquired,
 * 5 frame presented. Optional identity is ASCII, at most 128 bytes. */
void polar_station_trace_native(uint32_t stage, const uint8_t *identity, size_t length, uint64_t generation);
void polar_station_trace_native_grid(uint32_t stage, uint64_t key, uint32_t columns, uint32_t rows, uint32_t pixel_width, uint32_t pixel_height);
void polar_station_trace_presentation(uint64_t key, int64_t frame_counter, int64_t presentation_us);

/* Desktop-local pairing events are UTF-8 JSON, borrowed during the worker callback.
 * Tokens identify one native presentation. Actions: 1 approve, 2 reject, 3 close. */
typedef void (*StationDesktopPairingEvent)(uint64_t token, const char *json);
bool polar_station_desktop_pairing_open(uint64_t token, StationDesktopPairingEvent event);
void polar_station_desktop_pairing_action(uint64_t token, uint8_t action);

/* Shared local Station action catalog. Strings have static lifetime.
 * platform: 1 macOS physical keycode, 2 Linux normalized GDK keyval. */
typedef struct StationShortcutView {
    uint32_t action;
    uint8_t number;
    bool repeatable;
    bool shows_pane_identity;
    const char *key;
    const char *label;
} StationShortcutView;
typedef struct StationShortcutHintContext {
    uint32_t panes;
    uint32_t tabs;
    bool idea;
    bool panel_visible;
    bool compact_layout;
} StationShortcutHintContext;
/* Open compact Layout = 0, show Sessions = 1, close Control Center = 2. */
bool polar_station_control_center_page_shortcut_closes(bool visible, bool selected);
uint8_t polar_station_control_center_shortcut(bool visible, bool compact_layout);
enum {
    STATION_FILE_BROWSER_OPEN = 0,
    STATION_FILE_BROWSER_FOCUS = 1,
    STATION_FILE_BROWSER_CLOSE = 2,
};
uint8_t polar_station_file_browser_toggle(bool present, bool focused);
size_t polar_station_shortcut_hint_count(StationShortcutHintContext);
StationShortcutView polar_station_shortcut_hint_at(StationShortcutHintContext, size_t index);
size_t polar_station_shortcut_count(void);
char *polar_station_resource_image_path(const uint8_t *bytes, size_t len);
char *polar_station_resource_file_path(const uint8_t *bytes, size_t len);
bool polar_station_file_input_valid(const uint8_t *bytes, size_t len);
char *polar_station_file_capture(const uint8_t *bytes, size_t len);
bool polar_station_external_link(const uint8_t *bytes, size_t len);
typedef struct ResourceEditorHandle ResourceEditorHandle;
ResourceEditorHandle *polar_station_resource_editor_new(void);
char *polar_station_resource_editor_dispatch(ResourceEditorHandle *, const uint8_t *, size_t);
void polar_station_resource_editor_free(ResourceEditorHandle *);
typedef struct ResourceFileOpenHandle ResourceFileOpenHandle;
ResourceFileOpenHandle *polar_station_resource_file_open_new(void);
char *polar_station_resource_file_open_dispatch(ResourceFileOpenHandle *, const uint8_t *, size_t);
void polar_station_resource_file_open_free(ResourceFileOpenHandle *);
uint32_t polar_station_shortcut_lookup(uint32_t platform, uint32_t key);
char *polar_station_tmux_status_bar_view(const uint8_t *bytes, size_t len);
StationShortcutView polar_station_shortcut_at(size_t index);

typedef struct DesktopClientHandle DesktopClientHandle;
/* Native LGP state is shared Rust, never a TUI. UI-thread ownership: dispatch
 * and free must not race; returned strings use desktop_string_free. */
typedef struct LgpClientHandle LgpClientHandle;
LgpClientHandle *polar_station_input_new(void);
char *polar_station_input_dispatch(LgpClientHandle *, const uint8_t *, size_t);
char *polar_station_input_dispatch_at(LgpClientHandle *, const uint8_t *, size_t, uint64_t now_ms);
void polar_station_input_free(LgpClientHandle *);
LgpClientHandle *polar_station_lgp_client_new(void);
char *polar_station_lgp_client_dispatch(LgpClientHandle *, const uint8_t *, size_t);
void polar_station_lgp_client_free(LgpClientHandle *);
typedef void (*PolarStationDesktopWakeFn)(void *context);

/* Dequeue bytes until read returns zero. The wake callback signals the native
 * event loop and cannot reenter this API. Calls on each handle are serialized.
 * Closing the handle also ends callbacks and releases the tmux attachment. */
typedef struct DesktopTerminalHandle DesktopTerminalHandle;
DesktopTerminalHandle *polar_station_desktop_terminal_open(
    DesktopClientHandle *client, const char *config_json,
    PolarStationDesktopWakeFn wake, void *context);
DesktopTerminalHandle *polar_station_desktop_terminal_open_selected(
    const char *config_json, const char *terminal_type, const char *locale,
    PolarStationDesktopWakeFn wake, void *context);
uint64_t polar_station_desktop_terminal_read_revision(const DesktopTerminalHandle *);
size_t polar_station_desktop_terminal_read(DesktopTerminalHandle *, uint8_t *, size_t);
bool polar_station_desktop_terminal_write(const DesktopTerminalHandle *, const uint8_t *, size_t);
bool polar_station_desktop_terminal_viewport(
    const DesktopTerminalHandle *, uint16_t columns, uint16_t rows,
    uint16_t pixel_width, uint16_t pixel_height, bool focused);
char *polar_station_desktop_terminal_status(const DesktopTerminalHandle *);
void polar_station_desktop_terminal_close(DesktopTerminalHandle *);

/* All strings have static lifetime; callers must not free or modify them. */
typedef struct PolarStationRecoveryView {
    bool can_submit;
    bool local_enabled;
    const char *status;
    const char *save_label;
    const char *host_label;
    const char *local_label;
    const char *destination_label;
} PolarStationRecoveryView;

/* Remote SSH state never gates native Local entry or Host draft editing. */
PolarStationRecoveryView polar_station_recovery_view(
    bool connected, bool target_known, bool pending);

DesktopClientHandle *polar_station_desktop_client_new(
    const char *config_json,
    PolarStationDesktopWakeFn wake,
    void *wake_context
);
bool polar_station_desktop_client_start(DesktopClientHandle *handle);
bool polar_station_desktop_client_send_json(
    DesktopClientHandle *handle,
    const char *frame_json
);
/* 0 accepted; 1 not ready; 2 queue full; 3 unsupported; 4 invalid; 5 unavailable. */
uint32_t polar_station_desktop_client_send_json_status(DesktopClientHandle *handle, const char *frame_json);
uint64_t polar_station_desktop_client_generation(DesktopClientHandle *handle);
void polar_station_desktop_client_cancel_request(DesktopClientHandle *handle, uint64_t generation, const char *request_id);
char *polar_station_terminal_status_unavailable_json(void);
char *polar_station_desktop_client_pop_event_json(DesktopClientHandle *handle);
bool polar_station_desktop_lease(void);
/* 0 query, 1 background, 2 follow app, 3 start, 4 stop, 5 restart. Run 3-5 off the UI thread. */
char *polar_station_host_lifetime(bool local, uint8_t action);
char *polar_station_backend_view(const uint8_t *bytes, size_t len);
char *polar_station_desktop_client_backend_socket(DesktopClientHandle *handle);

bool polar_station_desktop_client_backend_json(DesktopClientHandle *handle, const char *request_json);

bool polar_station_desktop_client_session_json(DesktopClientHandle *handle, const char *request_json);

bool polar_station_desktop_client_layout_request_json(DesktopClientHandle *handle, const char *request_json);
bool polar_station_desktop_client_send_content_json(
    DesktopClientHandle *handle,
    const char *request_json
);
bool polar_station_desktop_client_is_ready(DesktopClientHandle *handle);
bool polar_station_desktop_client_has_pending(DesktopClientHandle *handle);
bool polar_station_desktop_client_retry_now(DesktopClientHandle *handle);
void polar_station_desktop_client_stop(DesktopClientHandle *handle);
void polar_station_desktop_client_free(DesktopClientHandle *handle);
/* Fn on macOS; Control + Super on Linux. Strings have static lifetime. */
typedef struct StationDictateShortcut {
    uint32_t mac_keycode;
    uint32_t linux_keyval;
    const char *label;
    const char *mac_label;
    const char *linux_label;
    const char *xdg_trigger;
} StationDictateShortcut;
StationDictateShortcut polar_station_dictate_shortcut(void);
typedef struct StationShortcutGesture StationShortcutGesture;
StationShortcutGesture *polar_station_shortcut_gesture_new(void);
uint32_t polar_station_shortcut_gesture_event(StationShortcutGesture *, uint32_t event, bool recording, bool can_start, bool can_use_original);
/* Physical monotonic event time in milliseconds; use one epoch per handle. */
uint32_t polar_station_shortcut_gesture_event_at(StationShortcutGesture *, uint32_t event, uint64_t event_ms, bool recording, bool can_start, bool can_use_original);
void polar_station_shortcut_gesture_free(StationShortcutGesture *);
typedef struct DictateHandle DictateHandle;
DictateHandle *polar_station_dictate_new(void);
char *polar_station_dictate_dispatch(DictateHandle *handle, const uint8_t *bytes, size_t length);
void polar_station_dictate_free(DictateHandle *handle);
/* Blocking speech calls belong on a background thread. Keep the handle alive
 * until all calls return. Returned strings use desktop_string_free. */
typedef struct DictateSpeech DictateSpeech;
DictateSpeech *polar_station_dictate_speech_new(void);
char *polar_station_dictate_local_wav(const DictateSpeech *handle, const uint8_t *pcm, size_t length);
char *polar_station_dictate_service_request(const DictateSpeech *handle, const uint8_t *json, size_t length);
bool polar_station_dictate_speech_append(const DictateSpeech *handle, const uint8_t *id, size_t id_length, const uint8_t *pcm, size_t pcm_length);
#define POLAR_STATION_DICTATE_WAVEFORM_BARS 22
typedef struct {
    bool updated;
    uint8_t levels[POLAR_STATION_DICTATE_WAVEFORM_BARS];
} PolarStationDictateWaveform;
bool polar_station_dictate_speech_append_metered(const DictateSpeech *handle, const uint8_t *id, size_t id_length, const uint8_t *pcm, size_t pcm_length, PolarStationDictateWaveform *waveform);
/* Reserve synchronously before dispatching a worker; every successful reserve
 * requires exactly one transcribe call, even if cancelled before it starts. */
bool polar_station_dictate_speech_finish(const DictateSpeech *handle, const uint8_t *id, size_t length);
bool polar_station_dictate_speech_interrupt_with_reason(const DictateSpeech *handle, const uint8_t *id, size_t length, const uint8_t *reason, size_t reason_length);
bool polar_station_dictate_speech_interrupt(const DictateSpeech *handle, const uint8_t *id, size_t length);
bool polar_station_dictate_speech_reserve(const DictateSpeech *handle, const uint8_t *id, size_t length);
char *polar_station_dictate_speech_transcribe(const DictateSpeech *handle,
    const uint8_t *id, size_t id_length, const uint8_t *pcm, size_t pcm_length);
void polar_station_dictate_speech_cancel(const DictateSpeech *handle, const uint8_t *id, size_t length);
typedef void (*PolarStationDictateProgress)(void *context, const uint8_t *id, size_t length, uint64_t saved_samples, const uint8_t *preview, size_t preview_length);
void polar_station_dictate_speech_set_progress(const DictateSpeech *handle, PolarStationDictateProgress callback, void *context);
typedef void (*PolarStationDictateHistory)(void *context, const uint8_t *json, size_t length);
void polar_station_dictate_speech_set_history(const DictateSpeech *handle, PolarStationDictateHistory callback, void *context);
void polar_station_dictate_speech_free(DictateSpeech *handle);
#ifdef __linux__
/* GLib UI thread only. Stop before reading PCM. Callbacks post notifications;
 * defer stop/free until the current GLib dispatch returns. */
typedef struct PolarStationAudio PolarStationAudio;
enum { POLAR_DICTATE_AUDIO_READY = 0, POLAR_DICTATE_AUDIO_LIMIT = 1, POLAR_DICTATE_AUDIO_ERROR = 2 };
typedef void (*PolarStationAudioCallback)(void *context, int event);
typedef void (*PolarStationAudioDeviceCallback)(void *context, const char *id, const char *label, bool done);
void polar_station_dictate_audio_set_devices_callback(PolarStationAudio *audio, PolarStationAudioDeviceCallback callback);
bool polar_station_dictate_audio_set_device(PolarStationAudio *audio, const char *name);
typedef bool (*PolarStationAudioChunkCallback)(void *context, const uint8_t *pcm, size_t length);
void polar_station_dictate_audio_set_chunk_callback(PolarStationAudio *audio, PolarStationAudioChunkCallback callback);
PolarStationAudio *polar_station_dictate_audio_new(PolarStationAudioCallback callback, void *context, uint32_t maximum_ms);
bool polar_station_dictate_audio_start(PolarStationAudio *audio);
void polar_station_dictate_audio_stop(PolarStationAudio *audio);
const uint8_t *polar_station_dictate_audio_bytes(const PolarStationAudio *audio, size_t *length);
const char *polar_station_dictate_audio_error(const PolarStationAudio *audio);
void polar_station_dictate_audio_free(PolarStationAudio *audio);
#endif

typedef struct SessionEditorHandle SessionEditorHandle;
SessionEditorHandle *polar_station_session_editor_new(void);
char *polar_station_session_editor_dispatch(SessionEditorHandle *handle, const uint8_t *bytes, size_t len);
void polar_station_session_editor_free(SessionEditorHandle *handle);
typedef struct ConnectionsHandle ConnectionsHandle;
ConnectionsHandle *polar_station_connections_new(void);
char *polar_station_connections_dispatch(ConnectionsHandle *handle, const uint8_t *bytes, size_t len);
void polar_station_connections_free(ConnectionsHandle *handle);
typedef struct AttentionHandle AttentionHandle;
AttentionHandle *polar_station_attention_new(void);
char *polar_station_attention_dispatch(AttentionHandle *, const uint8_t *, size_t);
void polar_station_attention_free(AttentionHandle *);
char *polar_station_agent_catalog_project(const uint8_t *bytes, size_t len);
char *polar_station_session_list_project(const uint8_t *bytes, size_t len);
typedef struct DiagnosticsHandle DiagnosticsHandle;
typedef struct SettingsTextHandle SettingsTextHandle;
SettingsTextHandle *polar_station_settings_text_new(void);
char *polar_station_settings_text_dispatch(SettingsTextHandle *, const uint8_t *, size_t);
void polar_station_settings_text_free(SettingsTextHandle *);
typedef struct SettingsEditHandle SettingsEditHandle;
SettingsEditHandle *polar_station_settings_edit_new(void);
char *polar_station_settings_edit_dispatch(SettingsEditHandle *, const uint8_t *, size_t);
void polar_station_settings_edit_free(SettingsEditHandle *);
typedef struct SettingsNavigationHandle SettingsNavigationHandle;
char *polar_station_voice_menu_values(const uint8_t *bytes, size_t len);
SettingsNavigationHandle *polar_station_settings_navigation_new(void);
char *polar_station_settings_navigation_dispatch(SettingsNavigationHandle *handle, const uint8_t *bytes, size_t len);
void polar_station_settings_navigation_free(SettingsNavigationHandle *handle);
/* Shared copy; free using polar_station_desktop_string_free. */
char *polar_station_tool_setup_copy(void);
DiagnosticsHandle *polar_station_diagnostics_new(void);
char *polar_station_diagnostics_dispatch(DiagnosticsHandle *handle, const uint8_t *bytes, size_t len);
void polar_station_diagnostics_free(DiagnosticsHandle *handle);
char *polar_station_diagnostics_project(const uint8_t *bytes, size_t len);
char *polar_station_workspace_lifecycle(const uint8_t *bytes, size_t len);
typedef struct StationLayoutFile StationLayoutFile;
StationLayoutFile *polar_station_layout_new(void);
void polar_station_layout_free(StationLayoutFile *handle);
bool polar_station_layout_read(const StationLayoutFile *handle, const char *path, char **output);
char *polar_station_layout_edit(const StationLayoutFile *handle, const char *path, const uint8_t *bytes, size_t len);

char *polar_station_pane_switcher(const uint8_t *bytes, size_t len);
/* A source shares the desktop connection's fact index. A view has one reader.
 * Passing NULL as source gives a layout-only view (no live terminal facts).
 * Bindings index a borrowed UTF-8 buffer, used only when replace_bindings is true.
 * Rows and text are immutable until batch_free, independent of source/view lifetime.
 * A reset replaces this view only. Otherwise merge by tab and id. */
typedef struct StationLayoutAdmissions StationLayoutAdmissions;
StationLayoutAdmissions *polar_station_layout_admissions_new(void);
bool polar_station_layout_reserve(StationLayoutAdmissions *owner, uint64_t token, size_t size);
void polar_station_layout_ack(StationLayoutAdmissions *owner, uint64_t token);
void polar_station_layout_admissions_free(StationLayoutAdmissions *owner);

typedef struct StationWorkspaceSource StationWorkspaceSource;
typedef struct StationWorkspaceView StationWorkspaceView;
typedef struct StationRowBatch StationRowBatch;
typedef struct { uint32_t offset, length; } StationRowSpan;
typedef struct {
    StationRowSpan tab, id, target, session, thread, kind, host, cwd;
    bool hidden;
} StationRowBinding;
typedef struct { const uint8_t *data; size_t len; } StationRowText;
typedef struct {
    StationRowText tab, id, kind, icon_path, title, label, host, project, cwd, preview;
    StationRowText replacement, visibility_label, session_name;
    int64_t updated_at;
    uint32_t number, up, down;
    uint8_t transport;
    bool remote, can_restart, hidden, can_toggle, file;
} StationPaneRow;
typedef struct {
    const StationPaneRow *rows;
    size_t count;
    uint64_t generation, start, end;
    bool reset;
} StationRowChanges;
StationWorkspaceSource *polar_station_workspace_source(DesktopClientHandle *client);
void polar_station_workspace_source_free(StationWorkspaceSource *source);
StationWorkspaceView *polar_station_workspace_view_new(const StationWorkspaceSource *source);
void polar_station_workspace_view_free(StationWorkspaceView *view);
StationRowBatch *polar_station_workspace_read(StationWorkspaceView *view, uint64_t sequence,
    bool replace_bindings, const StationRowBinding *bindings, size_t count,
    const uint8_t *text, size_t len, StationRowChanges *changes);
void polar_station_workspace_batch_free(StationRowBatch *batch);
char *polar_station_plan_pane_placement(const uint8_t *bytes, size_t len);
char *polar_station_workspace_manager_view(const uint8_t *bytes, size_t len);
char *polar_station_workspace_transfer(const uint8_t *bytes, size_t len);
void polar_station_desktop_string_free(char *value);

#ifdef __cplusplus
}
#endif

#endif
