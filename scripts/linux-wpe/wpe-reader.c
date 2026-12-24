/* One ephemeral headless view per request. Request = URL and budget in argv,
 * bundled page reader on stdin. Response = final URL, newline, JSON object.
 * All exits except 69 (unsupported web API) are final, including challenges. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wpe/webkit.h>
#include <wpe/headless/wpe-headless.h>

enum { INVALID = 65, CONNECTION = 68, FEATURE_MISSING = 69, FAILED = 70, TIMEOUT = 75 };

static struct {
    const char *target;
    gboolean epic;
    unsigned navigations;
    char script[65537];
    gboolean committed;
    gboolean reading;
    GMainLoop *loop;
    int status;
} page;

static void stop(int status)
{
    page.status = status;
    g_main_loop_quit(page.loop);
}

static gboolean timed_out(gpointer data)
{
    stop(TIMEOUT);
    return G_SOURCE_REMOVE;
}

/* Return true for a page the reader is allowed to inspect. Auth redirects
 * are handled separately and can never receive the page reader. */
static gboolean allowed(const char *url, gboolean redirect)
{
    if (!url || strlen(url) > 4096)
        return FALSE;
    g_autoptr(GUri) uri = g_uri_parse(url, G_URI_FLAGS_ENCODED, NULL);
    if (!uri || g_uri_get_userinfo(uri) || g_strcmp0(g_uri_get_scheme(uri), "https") ||
        (g_uri_get_port(uri) != -1 && g_uri_get_port(uri) != 443))
        return FALSE;
    const char *host = g_uri_get_host(uri);
    const char *path = g_uri_get_path(uri);
    if (!host || !path)
        return FALSE;
    if (!page.epic) {
        size_t length = strcspn(url, "?#");
        while (length && url[length - 1] == '/') length--;
        return length == strlen(page.target) && !strncmp(url, page.target, length);
    }
    if (redirect && !strcmp(host, "www.epicgames.com") && !strcmp(path, "/id/api/login"))
        return TRUE;
    if (strcmp(host, "store.epicgames.com"))
        return FALSE;
    if (redirect && (!strcmp(path, "/auth/login") || !strcmp(path, "/auth/callback")))
        return TRUE;
    if (strstr(page.target, "/browse?"))
        return g_regex_match_simple("^/(?:[A-Za-z]{2}(?:-[A-Za-z]{2})?/)?browse/?$", path, 0, 0);
    return !strcmp(path, "/") || !strcmp(path, "/en-US/") || !strcmp(path, "/en-US");
}

static gboolean policy(WebKitWebView *view, WebKitPolicyDecision *decision,
                       WebKitPolicyDecisionType kind, gpointer data)
{
    gboolean accept = FALSE;
    if (kind == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
        WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(
            WEBKIT_NAVIGATION_POLICY_DECISION(decision));
        const char *url = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
        accept = allowed(url, webkit_navigation_action_is_redirect(action)) && ++page.navigations <= 10;
    } else if (kind == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *response = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        WebKitURIResponse *resource = webkit_response_policy_decision_get_response(response);
        accept = webkit_response_policy_decision_is_mime_type_supported(response);
        if (webkit_response_policy_decision_is_main_frame_main_resource(response)) {
            guint code = webkit_uri_response_get_status_code(resource);
            if (!accept || code < 200 || code >= 300 ||
                !allowed(webkit_uri_response_get_uri(resource), FALSE)) {
                webkit_policy_decision_ignore(decision);
                stop(INVALID);
                return TRUE;
            }
        }
    }
    if (accept)
        webkit_policy_decision_use(decision);
    else
        webkit_policy_decision_ignore(decision);
    return TRUE;
}

static gboolean deny(WebKitWebView *view, WebKitPermissionRequest *request, gpointer data)
{
    webkit_permission_request_deny(request);
    return TRUE;
}

static gboolean no_dialog(WebKitWebView *view, WebKitScriptDialog *dialog, gpointer data)
{
    return TRUE;
}

static gboolean no_login(WebKitWebView *view, WebKitAuthenticationRequest *request, gpointer data)
{
    webkit_authentication_request_cancel(request);
    return TRUE;
}

static void no_download(WebKitNetworkSession *session, WebKitDownload *download, gpointer data)
{
    webkit_download_cancel(download);
}

static gboolean load_failed(WebKitWebView *view, WebKitLoadEvent event, const char *uri,
                            GError *error, gpointer data)
{
    stop(CONNECTION);
    return TRUE;
}

static void load_changed(WebKitWebView *view, WebKitLoadEvent event, gpointer data)
{
    if (event == WEBKIT_LOAD_STARTED)
        page.committed = FALSE;
    if (event == WEBKIT_LOAD_COMMITTED)
        page.committed = allowed(webkit_web_view_get_uri(view), FALSE);
}

static void result_ready(GObject *source, GAsyncResult *result, gpointer data)
{
    WebKitWebView *view = WEBKIT_WEB_VIEW(source);
    g_autoptr(JSCValue) value = webkit_web_view_evaluate_javascript_finish(view, result, NULL);
    page.reading = FALSE;
    const char *url = webkit_web_view_get_uri(view);
    if (!page.committed || !allowed(url, FALSE))
        return;
    if (!value) {
        stop(INVALID);
        return;
    }
    if (jsc_value_is_null(value) || jsc_value_is_undefined(value))
        return;
    if (!jsc_value_is_object(value)) {
        stop(INVALID);
        return;
    }
    if (jsc_value_object_has_property(value, "scoutMissingFeature")) {
        stop(FEATURE_MISSING);
        return;
    }
    if (jsc_value_object_has_property(value, "pending"))
        return;
    g_autofree char *json = jsc_value_to_json(value, 0);
    if (!json || strlen(json) > 65536) {
        stop(INVALID);
        return;
    }
    printf("%s\n%s\n", url, json);
    stop(0);
}

static gboolean poll_document(gpointer data)
{
    WebKitWebView *view = WEBKIT_WEB_VIEW(data);
    if (!page.reading && page.committed && allowed(webkit_web_view_get_uri(view), FALSE)) {
        page.reading = TRUE;
        webkit_web_view_evaluate_javascript(view, page.script, -1, "giveaway-scout",
                                            NULL, NULL, result_ready, NULL);
    }
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv)
{
    if (geteuid() == 0 || argc != 3)
        return INVALID;
    page.target = argv[1];
    page.epic = g_str_has_prefix(page.target, "https://store.epicgames.com/");
    if (!page.epic && !g_regex_match_simple(
        "^https://www\\.fanatical\\.com/en/(all-games|game/[a-z0-9-]{1,256})$", page.target, 0, 0))
        return INVALID;
    if (!allowed(page.target, FALSE))
        return INVALID;
    guint64 budget;
    if (!g_ascii_string_to_unsigned(argv[2], 10, 1, 35000, &budget, NULL))
        return INVALID;
    size_t size = fread(page.script, 1, sizeof page.script, stdin);
    if (!size || !feof(stdin) || size == sizeof page.script || !g_utf8_validate(page.script, size, NULL))
        return INVALID;

    /* Only JS APIs actually used by the bundled readers. Feature negotiation
     * runs in an isolated world, separately from any document scripts. */
    g_autofree char *script = g_strdup_printf(
        "(typeof globalThis.fetch !== 'function' || typeof Object.fromEntries !== 'function' || "
        "typeof Element.prototype.closest !== 'function') ? {scoutMissingFeature:true} : (\n%s\n)",
        page.script);
    if (strlen(script) >= sizeof page.script)
        return INVALID;
    g_strlcpy(page.script, script, sizeof page.script);
    page.loop = g_main_loop_new(NULL, FALSE);
    page.status = FAILED;
    g_setenv("WPE_PLATFORM", "headless", TRUE);
    WPEDisplay *display = wpe_display_headless_new();
    WebKitNetworkSession *session = webkit_network_session_new_ephemeral();
    WebKitWebView *view = WEBKIT_WEB_VIEW(g_object_new(
        WEBKIT_TYPE_WEB_VIEW, "display", display, "network-session", session, NULL));
    webkit_web_view_set_is_muted(view, TRUE);
    WPEView *wpe = webkit_web_view_get_wpe_view(view);
    if (!wpe)
        return FAILED;
    WPEToplevel *top = wpe_view_get_toplevel(wpe);
    if (top) wpe_toplevel_resize(top, 1200, 860);
    wpe_view_set_visible(wpe, TRUE);
    g_signal_connect(view, "decide-policy", G_CALLBACK(policy), NULL);
    g_signal_connect(view, "permission-request", G_CALLBACK(deny), NULL);
    g_signal_connect(view, "script-dialog", G_CALLBACK(no_dialog), NULL);
    g_signal_connect(view, "authenticate", G_CALLBACK(no_login), NULL);
    g_signal_connect(view, "load-failed", G_CALLBACK(load_failed), NULL);
    g_signal_connect(view, "load-changed", G_CALLBACK(load_changed), NULL);
    g_signal_connect(session, "download-started", G_CALLBACK(no_download), NULL);
    g_timeout_add((guint)budget, timed_out, NULL);
    g_timeout_add(250, poll_document, view);
    webkit_web_view_load_uri(view, page.target);
    g_main_loop_run(page.loop);
    const int status = page.status;
    webkit_web_view_stop_loading(view);
    g_object_unref(view);
    g_object_unref(session);
    g_object_unref(display);
    g_main_loop_unref(page.loop);
    return status;
}
