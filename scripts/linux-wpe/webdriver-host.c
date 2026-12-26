/* Only built into the development kit. WPEWebDriver starts one headless
 * context for the local Fanatical fixture. Scout never launches this host. */
#include <unistd.h>
#include <wpe/webkit.h>
#include <wpe/headless/wpe-headless.h>

static WebKitWebView *create_view(WebKitAutomationSession *session, WebKitWebView *view)
{
    if (webkit_web_view_get_uri(view))
        return NULL;
    webkit_web_view_load_uri(view, "about:blank");
    return view;
}

static void automation_started(WebKitWebContext *context, WebKitAutomationSession *session,
                               WebKitWebView *view)
{
    WebKitApplicationInfo *info = webkit_application_info_new();
    webkit_application_info_set_name(info, "ScoutWPE");
    webkit_application_info_set_version(info, webkit_get_major_version(),
                                         webkit_get_minor_version(), webkit_get_micro_version());
    webkit_automation_session_set_application_info(session, info);
    webkit_application_info_unref(info);
    g_signal_connect(session, "create-web-view", G_CALLBACK(create_view), view);
}

static gboolean policy(WebKitWebView *view, WebKitPolicyDecision *decision,
                       WebKitPolicyDecisionType kind, const char *target)
{
    gboolean allow = FALSE;
    if (kind == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
        WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(
            WEBKIT_NAVIGATION_POLICY_DECISION(decision));
        const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
        allow = !webkit_navigation_action_is_redirect(action) &&
            (!g_strcmp0(uri, target) || !g_strcmp0(uri, "about:blank"));
    } else if (kind == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *response = WEBKIT_RESPONSE_POLICY_DECISION(decision);
        WebKitURIResponse *resource = webkit_response_policy_decision_get_response(response);
        const char *uri = webkit_uri_response_get_uri(resource);
        allow = webkit_response_policy_decision_is_mime_type_supported(response) &&
            (!g_strcmp0(uri, "about:blank") ||
             (!g_strcmp0(uri, target) && webkit_uri_response_get_status_code(resource) == 200));
    }
    if (allow)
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

static void no_download(WebKitNetworkSession *session, WebKitDownload *download, gpointer data)
{
    webkit_download_cancel(download);
}

static gboolean timeout(gpointer loop)
{
    g_main_loop_quit(loop);
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv)
{
    guint64 port;
    if (geteuid() == 0 || argc != 3 || g_strcmp0(argv[1], "--automation") ||
        !g_ascii_string_to_unsigned(argv[2], 10, 1024, 65535, &port, NULL))
        return 64;

    g_autofree char *target = g_strdup_printf("http://127.0.0.1:%u/", (unsigned)port);
    g_set_application_name("ScoutWPE");
    g_setenv("WPE_PLATFORM", "headless", TRUE);
    WPEDisplay *display = wpe_display_headless_new();
    WebKitWebContext *context = g_object_new(WEBKIT_TYPE_WEB_CONTEXT, NULL);
    webkit_web_context_set_automation_allowed(context, TRUE);
    /* A controlled view gets its own ephemeral network session from WebKit. */
    WebKitWebView *view = WEBKIT_WEB_VIEW(g_object_new(
        WEBKIT_TYPE_WEB_VIEW, "web-context", context, "display", display,
        "is-controlled-by-automation", TRUE, NULL));
    WebKitNetworkSession *session = webkit_web_view_get_network_session(view);
    WPEView *wpe = webkit_web_view_get_wpe_view(view);
    if (!wpe || !session || !webkit_network_session_is_ephemeral(session))
        return 70;
    WPEToplevel *top = wpe_view_get_toplevel(wpe);
    if (top) wpe_toplevel_resize(top, 1200, 860);
    wpe_view_set_visible(wpe, TRUE);
    GMainLoop *loop = g_main_loop_new(NULL, FALSE);
    g_signal_connect(context, "automation-started", G_CALLBACK(automation_started), view);
    g_signal_connect(view, "decide-policy", G_CALLBACK(policy), target);
    g_signal_connect(view, "permission-request", G_CALLBACK(deny), NULL);
    g_signal_connect(session, "download-started", G_CALLBACK(no_download), NULL);
    g_signal_connect_swapped(view, "close", G_CALLBACK(g_main_loop_quit), loop);
    g_timeout_add_seconds(120, timeout, loop);
    g_main_loop_run(loop);
    g_object_unref(view);
    g_object_unref(context);
    g_object_unref(display);
    g_main_loop_unref(loop);
    return 0;
}
