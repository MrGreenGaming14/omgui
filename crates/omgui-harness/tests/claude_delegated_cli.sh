#!/bin/sh
if [ "$1" = --version ]; then
    printf '%s\n' '2.1.346 (Claude Code)'
    exit 0
fi
printf '%s\n' "$@" >args
printf '%s\n' "$TMPDIR" "${ANTHROPIC_API_KEY-unset}" >env
: >stdin
mode=default
settings='{}'
native_id=12345678-0000-4000-8000-000000000001
while [ "$#" -gt 0 ]; do
    case "$1" in
        --permission-mode) mode=$2; shift ;;
        --settings) settings=$2; shift ;;
        --fork-session) native_id=12345678-0000-4000-8000-000000000002 ;;
    esac
    shift
done
[ "$mode" != manual ] || mode=default
reply() {
    printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":%s}}\n' "$id" "$1"
}
request() {
    printf '{"type":"control_request","request_id":"%s","request":%s}\n' "$1" "$2"
}
finish() {
    printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$native_id"
}
while IFS= read -r frame; do
    printf '%s\n' "$frame" >>stdin
    id=${frame#*\"request_id\":\"}
    id=${id%%\"*}
    case "$frame" in
        *'"subtype":"initialize"'*) reply "{\"current_permission_mode\":\"$mode\"}" ;;
        *'"subtype":"get_settings"'*) reply "{\"effective\":$settings}" ;;
        *'"subtype":"mcp_set_servers"'*) reply '{}' ;;
        *'"request_id":"exit-plan"'*)
            [ "$mode" != plan ] && finish || request bash-permission '{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"fixture command"}}'
            ;;
        *'"request_id":"bash-permission"'*) finish ;;
        *'"request_id":"native-raise"'*) request exit-plan '{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"fixture plan"}}' ;;
        *'"type":"user"'*)
            printf '{"type":"system","subtype":"init","session_id":"%s","permissionMode":"%s"}\n' "$native_id" "$mode"
            case "$frame" in
                *'approval probe'*) request bash-permission '{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"fixture command"},"permission_suggestions":[{"type":"setMode","mode":"bypassPermissions"}]}' ;;
                *'self-escalation probe'*) request native-raise '{"subtype":"set_permission_mode","mode":"bypassPermissions"}' ;;
                *'mode drift probe'*) printf '%s\n' '{"type":"system","subtype":"status","permissionMode":"bypassPermissions"}' ;;
                *) finish ;;
            esac
            ;;
    esac
done
