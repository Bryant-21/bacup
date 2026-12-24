; OnSyncVariableNetworkChanged (server-to-client replication of HeartState/TongueState) is
; FO76-only and dropped; the alias script calls SetHeartStateClient directly and OnLoad
; replays the current state.
; @drop-member OnSyncVariableNetworkChanged
