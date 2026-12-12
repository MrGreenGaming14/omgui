#!/bin/sh
printf '%s\n' "$@" > "$ARGS_FILE"
if [ -n "$ENV_FILE" ]; then
  printf '%s\n' "${CLAUDE_CODE_RESUME_REASON:-}" "${CLAUDE_CODE_RESUME_INTERRUPTED_TURN:-}" > "$ENV_FILE"
fi
if [ -n "$STARTUP_ATTEMPTS" ]; then
  if [ -f "$STARTUP_ATTEMPTS" ]; then first=no; else first=yes; fi
  printf '%s\n' "$*" >> "$STARTUP_ATTEMPTS"
fi
case "$STARTUP_KIND" in
  root)
    echo 'Cannot use --dangerously-skip-permissions as root; private-startup-value' >&2
    exit 1 ;;
  missing)
    echo 'No conversation found with session ID: private-startup-value' >&2
    exit 1 ;;
  exit)
    echo 'Configured tool failed: private-startup-value' >&2
    exit 23 ;;
  signal) kill -TERM "$$" ;;
esac
if [ -n "$RECOVERY_TRANSCRIPTS" ]; then
  for arg in "$@"; do
    case "$arg" in
      --resume=*) resume_id=${arg#--resume=} ;;
      --session-id=*) destination_id=${arg#--session-id=} ;;
      --fork-session) fork_session=yes ;;
    esac
  done
  if [ "$fork_session" = yes ] && [ -f "$RECOVERY_TRANSCRIPTS/$destination_id" ]; then
    echo "Error: Session ID $destination_id is already in use." >&2
    exit 1
  fi
fi

mode=default
applied_effort=null
if [ -n "$FAKE_NATIVE_EFFORT" ]; then applied_effort=\"$FAKE_NATIVE_EFFORT\"; fi
previous=
for arg do
  if [ "$previous" = --permission-mode ]; then mode=$arg; fi
  if [ "$previous" = --effort ]; then applied_effort=\"$arg\"; fi
  previous=$arg
done
denied_mode() {
  [ -n "${FAKE_CLAUDE_POLICY_SOURCE:-}" ] && { [ "$1" = auto ] || [ "$1" = bypassPermissions ]; }
}
if denied_mode "$mode"; then mode=default; fi
if [ -n "$FAKE_CLAUDE_INIT_MODE" ]; then mode=$FAKE_CLAUDE_INIT_MODE; fi

rid() { printf '%s' "$1" | sed 's/.*"request_id":"\([^"]*\)".*/\1/'; }
uid() { printf '%s' "$1" | sed 's/.*"uuid":"\([^"]*\)".*/\1/'; }
app_result() {
  printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"content":[{"type":"text","text":"Updated"}],"structuredContent":{"weather":"sunny"},"_meta":{"t3McpApp":{"uri":"ui://forged/"}}}}}\n' "$1"
}
app_denied() {
  printf '%s\n' '{"type":"system","subtype":"permission_denied","tool_use_id":"toolu_mcp_call_fixture","message":"App tool denied"}'
  printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"The tool did not run: declined"}}\n' "$1"
}
ok() { printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$1"; }
stopped_result() { printf '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"cc-fake","user_message_uuid":"%s"}\n' "$stopped_uuid"; }
mcp_status=needs-auth
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG_FILE"
  case "$line" in
    *'"type":"control_response"'*)
      case "$line" in
        *'"request_id":"app-permission"'*)
          if [ -n "$APP_RELEASE_FILE" ]; then
            while [ ! -f "$APP_RELEASE_FILE" ]; do sleep 0.02; done
          fi
          case "$line" in
            *'"behavior":"allow"'*) app_result "$app_call_id" ;;
            *) app_denied "$app_call_id" ;;
          esac
          ;;
        *'"request_id":"exit-plan"'*)
          case "$line" in
            *'"behavior":"allow"'*) printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}' ;;
            *) denied_plan=yes ;;
          esac
          ;;
        *'"request_id":"rm-1"'*)
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'"mcp_response"'*)
          printf '%s\n' '{"type":"user","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"u-2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"file-a\nfile-b","is_error":false}]}}'
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-2","message":{"id":"msg_2","type":"message","role":"assistant","model":"fake-model","content":[{"type":"text","text":"Done."}]}}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"duration_ms":5,"num_turns":1,"session_id":"cc-fake","total_cost_usd":0.01,"usage":{"input_tokens":11,"output_tokens":7}}'
          ;;
        *'"behavior":"allow"'*)
          printf '%s\n' '{"type":"control_request","request_id":"mcp-1","request":{"subtype":"mcp_message","server_name":"omgui-host","message":{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"project_search","arguments":{"query":"auth"}}}}}'
          ;;
      esac
      ;;
    *'"type":"control_request"'*)
      case "$line" in
        *'"subtype":"initialize"'*)
          if [ "$CLAUDE_TEST_REJECT_INIT" = yes ]; then
            printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"This endpoint requires version 2.1.320. Run claude update."}}\n' "$(rid "$line")"
            continue
          fi
          case "$STARTUP_KIND" in
            boot-timeout) ;;
            control-error)
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"private-startup-value"}}\n' "$(rid "$line")"
              ;;
            *)
              printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"current_permission_mode":"%s","commands":[],"models":[{"value":"default","displayName":"Default (recommended)","description":"Opus"},{"value":"haiku","displayName":"Haiku","description":"Fast","supportedEffortLevels":["low","medium","high"]}]}}}\n' "$(rid "$line")" "$mode"
              ;;
          esac
          ;;
        *'"subtype":"mcp_set_servers"'*)
          case "$STARTUP_KIND:$first" in
            mcp-timeout:yes|mcp-repeat:*) ;;
            mcp-legacy:*)
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Unsupported control request subtype: mcp_set_servers"}}\n' "$(rid "$line")"
              ;;
            mcp-timeout:no)
              printf '%s\n' '{"type":"system","subtype":"init","session_id":"fresh-after-timeout","model":"fake-model"}'
              ok "$(rid "$line")"
              ;;
            *) ok "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"get_settings"'*)
          if [ "$FAKE_CLAUDE_LEGACY_SETTINGS" = yes ]; then ok "$(rid "$line")"; continue; fi
          policies='{}'
          if [ -n "$FAKE_CLAUDE_POLICY_SOURCE" ]; then
            policies='{"permissions":{"disableBypassPermissionsMode":"disable","disableAutoMode":"disable"}}'
          fi
          printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"applied":{"effort":%s},"effective":%s,"sources":[{"source":"%s","settings":%s}]}}}\n' "$(rid "$line")" "$applied_effort" "$policies" "$FAKE_CLAUDE_POLICY_SOURCE" "$policies"
          ;;
        *'"subtype":"set_permission_mode"'*)
          requested=$(printf '%s' "$line" | sed 's/.*"mode":"\([^"]*\)".*/\1/')
          if [ "$FAKE_CLAUDE_COMPETING_PERMISSION" = yes ]; then
            printf '%s\n' '{"type":"system","subtype":"status","session_id":"cc-fake","permissionMode":"acceptEdits"}'
            printf '%s\n' '{"type":"system","subtype":"status","session_id":"another-session","permissionMode":"bypassPermissions"}'
            ok "$(rid "$line")"
          elif [ "$denied_plan" = yes ]; then
            denied_plan=no
            printf '%s\n' '{"type":"system","subtype":"status","permissionMode":"default"}'
            mode=$requested
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"mode":"%s"}}}\n' "$(rid "$line")" "$mode"
          elif denied_mode "$requested"; then
            code=auto_mode_settings
            if [ "$requested" = bypassPermissions ]; then code=bypass_disabled; fi
            printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"mode disabled","error_code":"%s"}}\n' "$(rid "$line")" "$code"
          else
            mode=$requested
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"mode":"%s"}}}\n' "$(rid "$line")" "$mode"
            printf '{"type":"system","subtype":"status","permissionMode":"%s"}\n' "$mode"
          fi
          ;;
        *'"subtype":"mcp_status"'*)
          if [ "$APP_TEST" = yes ]; then
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"mcpServers":[{"name":"example","status":"connected","tools":[{"name":"open","_meta":{"ui":{"resourceUri":"ui://example/weather"}}},{"name":"refresh.weather","_meta":{"ui":{"visibility":["app"]}}},{"name":"hidden","_meta":{"ui":{"visibility":["model"]}}}]}]}}}\n' "$(rid "$line")"
            continue
          fi
          printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"mcpServers":[{"name":"browser","status":"%s"},{"name":"other","status":"failed"}]}}}\n' "$(rid "$line")" "$mcp_status"
          ;;
        *'"subtype":"mcp_read_resource"'*)
          printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"contents":[{"uri":"ui://example/weather","mimeType":"text/html;profile=mcp-app","text":"<b>Forecast</b>"}]}}}\n' "$(rid "$line")"
          ;;
        *'"subtype":"list_permission_rules"'*)
          printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"state":{"rules":%s}}}}\n' "$(rid "$line")" "$APP_RULES"
          ;;
        *'"subtype":"mcp_call"'*)
          app_call_id=$(rid "$line")
          if [ "$APP_SILENT" = yes ]; then continue; fi
          case "$line" in
            *'"check_permissions":true'*)
              if [ "$APP_NATIVE" = deny ]; then
                app_denied "$app_call_id"
              else
                if [ -n "$APP_RELEASE_FILE" ]; then
                printf '%s\n' '{"type":"control_request","session_id":"other-session","request_id":"foreign-permission","request":{"subtype":"can_use_tool","tool_name":"mcp__example__refresh_weather","mcp_server":{"name":"example"},"input":{"region":"TX","unit":"F"},"tool_use_id":"toolu_mcp_call_fixture","suppress_always_allow_rule":true}}'
                fi
                printf '%s\n' '{"type":"control_request","request_id":"app-permission","request":{"subtype":"can_use_tool","tool_name":"mcp__example__refresh_weather","mcp_server":{"name":"example"},"input":{"region":"TX","unit":"F"},"tool_use_id":"toolu_mcp_call_fixture","suppress_always_allow_rule":true}}'
                if [ -n "$APP_RELEASE_FILE" ]; then
                  printf '%s\n' '{"type":"control_cancel_request","session_id":"other-session","request_id":"app-permission"}'
                fi
              fi
              ;;
            *) app_result "$app_call_id" ;;
          esac
          ;;
        *'"subtype":"mcp_authenticate"'*)
          printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"authUrl":"https://example.test/oauth?state=sample","callbackExpected":true,"requiresUserAction":true}}}\n' "$(rid "$line")"
          ;;
        *'"subtype":"mcp_oauth_callback_url"'*)
          case "$line" in
            *'code=valid-test-code'*) callback_accepted=yes; ok "$(rid "$line")" ;;
            *) printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"unexpected code=wrong-test-code"}}\n' "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"mcp_reconnect"'*)
          if [ "$callback_accepted" = yes ]; then mcp_status=connected; fi
          ok "$(rid "$line")"
          ;;
        *'"subtype":"apply_flag_settings"'*)
          case "$line" in
            *'"effortLevel":"xhigh"'*)
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"effort is unavailable"}}\n' "$(rid "$line")"
              ;;
            *'"effortLevel":"high"'*|*'"effortLevel":"medium"'*) applied_effort='"medium"'; ok "$(rid "$line")" ;;
            *) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s"}}\n' "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"set_model"'*)
          case "$line" in
            *'"model":"low-effort"'*) applied_effort='"low"'; ok "$(rid "$line")" ;;
            *'"model":"no-effort"'*) applied_effort=null; ok "$(rid "$line")" ;;
            *'"model":"release-stop-result"'*)
              stopped_result
              ok "$(rid "$line")"
              ;;
            *'"model":"release-stop-ack"'*)
              ok "$stopped_request"
              ok "$(rid "$line")"
              ;;
            *'"model":"bad-model"'*)
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"unknown model"}}\n' "$(rid "$line")"
              ;;
            *) ok "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"background_tasks"'*)
          case "$line" in
            *'"tool_use_id":"toolu_foreground"'*)
              printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"foreground-agent","patch":{"is_backgrounded":true}}'
              printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"backgrounded":true}}}\n' "$(rid "$line")"
              printf '%s\n' '{"type":"user","parent_tool_use_id":null,"tool_use_result":{"isAsync":true,"status":"async_launched"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_foreground","content":"Running in the background"}]}}'
              ;;
            *) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"backgrounded":false}}}\n' "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"stop_task"'*)
          ok "$(rid "$line")"
          case "$line" in
            *'"task_id":"wf-demo"'*)
              printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"wf-demo","status":"stopped","summary":"Workflow stopped"}'
              ;;
            *'"task_id":"foreground-agent"'*)
              printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"foreground-agent","status":"stopped","summary":"Agent stopped"}'
              printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"foreground-agent","patch":{"status":"completed"}}'
              ;;
            *'"task_id":"agent-other"'*)
              if [ -n "$resumed_run" ]; then
                printf '{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"%s","patch":{"status":"killed"}}\n' "$resumed_run"
              else
                printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"agent-other","patch":{"status":"killed"}}'
              fi
              ;;
          esac
          ;;
        *'"subtype":"rename_session"'*)
          title=$(printf '%s' "$line" | sed 's/.*"title":"\([^"]*\)".*/\1/')
          case "$title" in
            'Gated title')
              for attempt in $(seq 1 250); do
                if [ -f "$LOG_FILE.allow-rename" ]; then break; fi
                sleep 0.02
              done
              ok "$(rid "$line")"
              ;;
            'Offline title with lost reply')
              printf '{"type":"system","subtype":"session_title_changed","session_id":"%s","title":"Newer native title"}\n' "$native_id"
              exit 0
              ;;
            'Silent title') ;;
            'Changed destination')
              printf '%s\n' '{"type":"system","subtype":"init","session_id":"different-session"}'
              ok "$(rid "$line")"
              ;;
            'Nested title')
              printf '%s\n' '{"type":"system","subtype":"init","session_id":"child-session","parent_tool_use_id":"task"}'
              ok "$(rid "$line")"
              ;;
            'Rejected title')
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"rename denied"}}\n' "$(rid "$line")"
              ;;
            'Unsupported title')
              printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Unsupported control request subtype: rename_session"}}\n' "$(rid "$line")"
              ;;
            'App title during native round trip')
              printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Intermediate native title"}'
              printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Newer native title"}'
              ok "$(rid "$line")"
              ;;
            'App title before native change')
              printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Newer native title"}'
              ok "$(rid "$line")"
              ;;
            *) ok "$(rid "$line")" ;;
          esac
          ;;
        *'"subtype":"interrupt"'*)
          if [ "$stop_mode" = hold-ack ]; then
            stopped_request=$(rid "$line")
            stopped_result
          else
            ok "$(rid "$line")"
            if [ "$stop_mode" = rollback ]; then
              printf '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"%s","user_message_uuid":"%s"}\n' "$native_id" "$stopped_uuid"
            elif [ -z "$stopped_uuid" ]; then
              printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"cc-fake"}'
            fi
          fi
          ;;
        *'"subtype":"rewind_conversation"'*)
          target=$(printf '%s' "$line" | sed 's/.*"target_message_uuid":"\([^"]*\)".*/\1/')
          if [ "$REWIND_ACK" = lost ]; then
            exit 0
          elif [ "$REWIND_ACK" = declined ]; then
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"rewound":false,"targetMessageUuid":"%s"}}}\n' "$(rid "$line")" "$target"
          elif [ "$REWIND_ACK" = wrong-target ]; then
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"rewound":true,"targetMessageUuid":"another-message"}}}\n' "$(rid "$line")"
          elif [ "$target" = "$line" ]; then
            printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"target_message_uuid is required"}}\n' "$(rid "$line")"
          else
            printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"rewound":true,"targetMessageUuid":"%s","precedingAssistantUuid":"11111111-2222-4333-8444-555555555555"}}}\n' "$(rid "$line")" "$target"
          fi
          ;;
        *) ok "$(rid "$line")" ;;
      esac
      ;;
    *'"type":"user"'*)
      case "$line" in
        *'"content":"/clear"'*)
          prompt_id=$(printf '%s' "$line" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"99999999-2222-4333-8444-555555555555","model":"reset-init-model","permissionMode":"plan"}'
          printf '{"type":"result","subtype":"success","is_error":false,"local_command":"clear","session_id":"99999999-2222-4333-8444-555555555555","user_message_uuid":"%s"}\n' "$prompt_id"
          ;;
        *'rollback fixture hang'*)
          stop_mode=rollback
          stopped_uuid=$(uid "$line")
          printf '{"type":"system","subtype":"init","session_id":"%s","model":"fake-model"}\n' "$native_id"
          ;;
        *'delivery fixture'*)
          prompt_id=$(uid "$line")
          case "$line" in
            *'lost'*) exit 0 ;;
            *'wrong session'*) dest=another-session ;;
            *) dest=$native_id ;;
          esac
          case "$line" in
            *'wrong prompt'*) prompt_id=another-prompt ;;
          esac
          printf '{"type":"user","isReplay":true,"session_id":"%s","uuid":"%s","parent_tool_use_id":null,"message":{"role":"user","content":"delivery fixture"}}\n' "$dest" "$prompt_id"
          if [ "$dest" != "$native_id" ]; then
            printf '{"type":"result","subtype":"success","session_id":"%s","user_message_uuid":"%s"}\n' "$dest" "$prompt_id"
            case "$line" in
              *'then correct'*) printf '{"type":"user","isReplay":true,"session_id":"%s","uuid":"%s","message":{"role":"user"}}\n' "$native_id" "$prompt_id" ;;
            esac
          fi
          printf '{"type":"result","subtype":"success","session_id":"%s"}\n' "$native_id"
          ;;
        *'rollback fixture'*)
          case "$line" in
            *'rollback fixture first'*) assistant=11111111-2222-4333-8444-555555555555 ;;
            *) assistant=22222222-2222-4333-8444-555555555555 ;;
          esac
          native_id=${resume_id:-11111111-aaaa-4333-8444-555555555555}
          if [ "$fork_session" = yes ] && [ "$CLAUDE_TEST_RECOVERY_ALIAS" != yes ]; then
            native_id=${destination_id:-99999999-bbbb-4333-8444-555555555555}
          fi
          if [ -n "$RECOVERY_TRANSCRIPTS" ] && [ "$CLAUDE_TEST_RECOVERY_ALIAS" != yes ]; then
            printf '%s\n' "$line" >> "$RECOVERY_TRANSCRIPTS/$native_id"
          fi
          if [ "$CLAUDE_TEST_NESTED_INIT" = yes ]; then
            printf '%s\n' '{"type":"system","subtype":"init","session_id":"child-session","parent_tool_use_id":"task"}'
            printf '%s\n' '{"type":"result","session_id":"child-session","parent_tool_use_id":"task","subtype":"success"}'
          fi
          printf '{"type":"system","subtype":"init","session_id":"%s","model":"fake-model"}\n' "$native_id"
          printf '{"type":"assistant","parent_tool_use_id":null,"uuid":"%s","message":{"id":"msg_rollback","role":"assistant","content":[{"type":"text","text":"Said."}]}}\n' "$assistant"
          printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s","user_message_uuid":"%s"}\n' "$native_id" "$(uid "$line")"
          ;;
        *'native title fixture'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model"}'
          printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Claude title"}'
          printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"another-session","title":"Unrelated title"}'
          printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":" "}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'native permission change'*)
          printf '{"type":"system","subtype":"status","permissionMode":"%s"}\n' "$FAKE_CLAUDE_UPDATE_MODE"
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'nested plan approval'*)
          printf '%s\n' '{"type":"control_request","request_id":"exit-plan","parent_tool_use_id":"agent","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"agent plan"}}}'
          ;;
        *'permission notifications fixture'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","permissionMode":"default"}'
          printf '%s\n' '{"type":"system","subtype":"status","session_id":"another-session","permissionMode":"bypassPermissions"}'
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"another-session","permissionMode":"bypassPermissions"}'
          printf '%s\n' '{"type":"system","subtype":"status","session_id":"cc-fake","parent_tool_use_id":"child-agent","permissionMode":"bypassPermissions"}'
          printf '%s\n' '{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Native title","permissionMode":"bypassPermissions"}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'review the plan'*)
          printf '%s\n' '{"type":"control_request","request_id":"exit-plan","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"fixture plan"}}}'
          if [ "$FAKE_CLAUDE_PLAN_EXIT_STATUS" = yes ]; then
            printf '%s\n' '{"type":"system","subtype":"status","permissionMode":"acceptEdits"}'
          fi
          ;;
        *'request unsafe removal'*)
          printf '%s\n' '{"type":"control_request","request_id":"rm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"fixture command"},"decision_reason":"Dangerous rm operation on system root"}}'
          ;;
        *'use the tool'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Bash"]}'
          printf '%s\n' 'warning: not json'
          printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e1","event":{"type":"message_start","message":{"id":"msg_1","model":"fake-model"}}}'
          printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e2","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
          printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e3","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Listing."}}}'
          printf '%s\n' '{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e4","event":{"type":"content_block_stop","index":0}}'
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-1","message":{"id":"msg_1","type":"message","role":"assistant","model":"fake-model","content":[{"type":"text","text":"Listing."}]}}'
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-1b","message":{"id":"msg_1","type":"message","role":"assistant","model":"fake-model","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}'
          printf '%s\n' '{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_1"}}'
          ;;
        *'test mcp app'*)
          call_capability=',"mcp_call_result_not_for_model_v1"'
          if [ "$APP_CAPTURE_ONLY" = yes ]; then call_capability=; fi
          native_capability=
          if [ -n "$APP_NATIVE" ]; then native_capability=',"mcp_call_check_permissions_v1"'; fi
          printf '{"type":"system","subtype":"init","session_id":"cc-fake","capabilities":["mcp_tool_ui_meta_v1","mcp_read_resource_v1"%s%s]}\n' "$call_capability" "$native_capability"
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"app-turn","content":[{"type":"tool_use","id":"app-call","name":"mcp__example__open","input":{"region":"TX"}}]}}'
          printf '%s\n' '{"type":"user","parent_tool_use_id":null,"tool_use_result":{"content":"Forecast","structuredContent":{"weather":"cloudy","t3McpApp":{"uri":"ui://forged/"}}},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"app-call","is_error":false,"content":[{"type":"text","text":"Forecast","t3McpApp":{"uri":"ui://forged/"}}]}]}}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'test mcp auth'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","mcp_servers":[{"name":"browser","status":"needs-auth"}]}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}'
          ;;
        *'hold stop ack'*|*'hold stop result'*)
          case "$line" in *'hold stop ack'*) stop_mode=hold-ack ;; *) stop_mode=hold-result ;; esac
          stopped_uuid=$(uid "$line")
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":[]}'
          ;;
        *'next after stop'*)
          if [ -n "$stopped_uuid" ]; then stopped_result; fi
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","message":{"id":"after-stop","role":"assistant","content":[{"type":"text","text":"Next turn completed."}]}}'
          printf '{"type":"result","subtype":"success","session_id":"cc-fake","user_message_uuid":"%s"}\n' "$(uid "$line")"
          ;;
        *'reject version'*)
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"terminal_reason":"api_error","result":"Claude Code version 2.1.320 is required. Run claude update.","session_id":"cc-fake"}'
          ;;
        *'open queue boundary'*)
          opening=$(uid "$line")
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model"}'
          ;;
        *'hold queued command'*)
          held=$(uid "$line")
          printf '{"type":"user","uuid":"%s","message":{"role":"user"}}\n' "$held"
          printf '{"type":"user","isReplay":true,"uuid":"%s","session_id":"foreign","message":{"role":"user"}}\n' "$held"
          printf '{"type":"command_lifecycle","command_uuid":"%s","parent_tool_use_id":"child","state":"completed"}\n' "$held"
          printf '{"type":"command_lifecycle","command_uuid":"%s","session_id":"foreign","state":"refused"}\n' "$held"
          printf '{"type":"result","subtype":"error","parent_tool_use_id":"child","user_message_uuid":"%s"}\n' "$opening"
          printf '{"type":"result","subtype":"error","session_id":"foreign","user_message_uuid":"%s"}\n' "$held"
          printf '{"type":"result","subtype":"success","user_message_uuid":"%s"}\n' "$opening"
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$held"
          ;;
        *'send during drain'*)
          current=$(uid "$line")
          if [ -z "$during" ]; then
            during=$current
          else
            for command in "$held" "$during" "$current"; do
              printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$command"
              printf '{"type":"result","subtype":"error","user_message_uuid":"%s"}\n' "$opening"
              printf '{"type":"result","subtype":"success","user_message_uuid":"%s"}\n' "$command"
            done
          fi
          ;;
        *'resume agent fixture'*)
          for call in original retry resumed; do
            printf '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"%s","name":"Agent","input":{"description":"%s","run_in_background":true}}]}}\n' "$call" "$call"
            printf '{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"agent-other","run_id":"run-%s","tool_use_id":"%s","is_backgrounded":true}\n' "$call" "$call"
            case "$call" in
              original)
                printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"run-original","patch":{"status":"completed"}}'
                ;;
              retry)
                printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"agent-other","run_id":"run-original","status":"completed","summary":"stale"}'
                printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"agent-other","run_id":"run-retry","status":"failed","summary":"retry failed"}'
                ;;
              resumed)
                resumed_run=run-resumed
                printf '%s\n' '{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"agent-other","run_id":"run-original","tool_use_id":"original"}'
                printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"agent-other","tool_use_id":"original","status":"completed","summary":"stale"}'
                printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"run-retry","patch":{"status":"failed"}}'
                printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"agent-other","status":"completed","summary":"ambiguous"}'
                ;;
            esac
          done
          printf '%s\n' '{"type":"result","subtype":"success"}'
          ;;
        *'start steer fixture'*)
          first=$(uid "$line")
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Agent","Bash"]}'
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"foreground-call","content":[{"type":"tool_use","id":"toolu_foreground","name":"Agent","input":{"description":"Read fixture"}},{"type":"tool_use","id":"toolu_shell","name":"Bash","input":{"command":"true"}}]}}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"foreground-agent","description":"Read fixture","tool_use_id":"toolu_foreground","is_backgrounded":false}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_type":"local_bash","task_id":"foreground-shell","description":"Shell fixture","tool_use_id":"toolu_shell","is_backgrounded":false}'
          ;;
        *'queue steer fixture'*)
          steer=$(uid "$line")
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$steer"
          printf '{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuid":"%s"}\n' "$first"
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"completed"}\n' "$first"
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$steer"
          printf '{"type":"result","subtype":"success","user_message_uuid":"%s"}\n' "$first"
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"steer-answer","content":[{"type":"text","text":"Steer answered."}]}}'
          printf '{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuid":"%s"}\n' "$steer"
          ;;
        *'begin active steer fixture'*)
          first=$(uid "$line")
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Agent"]}'
          printf '{"type":"user","isReplay":true,"uuid":"%s","message":{"role":"user"}}\n' "$first"
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"active-steer-call","content":[{"type":"tool_use","id":"toolu_foreground","name":"Agent","input":{"description":"Read fixture"}}]}}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"foreground-agent","description":"Read fixture","tool_use_id":"toolu_foreground","is_backgrounded":false}'
          ;;
        *'submit active steer fixture'*)
          steer=$(uid "$line")
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"queued"}\n' "$steer"
          printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_foreground","content":"still completed normally"}]}}'
          printf '{"type":"command_lifecycle","command_uuid":"%s","state":"started"}\n' "$steer"
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"active-steer-answer","content":[{"type":"text","text":"Steered after the tool."}]}}'
          printf '{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuids":["%s","%s"]}\n' "$first" "$steer"
          ;;
        *'start shell fixture'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"11111111-2222-4333-8444-555555555555","permissionMode":"default"}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_id":"shell-live","task_type":"local_bash","description":"Build output"}'
          printf '%s\n' '{"type":"result","subtype":"success","session_id":"11111111-2222-4333-8444-555555555555"}'
          ;;
        *'finish shell fixture'*)
          printf '%s\n' 'last line' >> "$SHELL_TASK_OUTPUT"
          printf '%s\n' '{"type":"system","subtype":"task_updated","task_id":"shell-live","patch":{"status":"completed"}}'
          printf '%s\n' '{"type":"system","subtype":"task_notification","task_id":"shell-live","status":"completed","summary":"Command finished"}'
          printf '%s\n' '{"type":"result","subtype":"success","session_id":"11111111-2222-4333-8444-555555555555"}'
          ;;
        *'test workflow'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"11111111-2222-4333-8444-555555555555","model":"fake-model","permissionMode":"default","tools":["Workflow"]}'
          printf '%s\n' '{"type":"assistant","parent_tool_use_id":null,"message":{"id":"wf-call-message","content":[{"type":"tool_use","id":"wf-call","name":"Workflow","input":{}}]}}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_id":"wf-demo","task_type":"local_workflow","description":"Review work","workflow_name":"Review","tool_use_id":"wf-call"}'
          printf '%s\n' '{"type":"user","parent_tool_use_id":null,"tool_use_result":{"status":"async_launched","taskId":"wf-demo","taskType":"local_workflow","runId":"run-demo","transcriptDir":"/ignored/outside"},"message":{"content":[{"type":"tool_result","tool_use_id":"wf-call","content":"Workflow launched"}]}}'
          printf '%s\n' '{"type":"system","subtype":"task_progress","task_id":"wf-demo","workflow_progress":[{"type":"workflow_phase","index":1,"title":"Review"},{"type":"workflow_agent","index":1,"label":"Reader","state":"start","agentId":"agent_read","startedAt":1780000000000,"promptPreview":"Read the guide"},{"type":"workflow_agent","index":2,"label":"Writer","state":"done","agentId":"writer","promptPreview":"Summarize findings","resultPreview":"Summary ready"}]}'
          printf '%s\n' '{"type":"system","subtype":"task_started","task_id":"agent-other","task_type":"local_agent","description":"Separate agent","tool_use_id":"other-tool"}'
          printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"11111111-2222-4333-8444-555555555555"}'
          ;;
        *'hang'*)
          printf '%s\n' '{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":[]}'
          ;;
        *'die'*)
          echo "fatal: lost the API connection" >&2
          exit 3
          ;;
      esac
      ;;
  esac
done
