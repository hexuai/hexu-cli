cg="/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup)"
mkdir -p "$cg/daemon" "$cg/workspaces"
printf "0\n" > "$cg/daemon/cgroup.procs"
for c in memory cpu io pids; do
  grep -qw "$c" "$cg/cgroup.controllers" 2>/dev/null && printf "+%s\n" "$c" > "$cg/cgroup.subtree_control" 2>/dev/null || true
  grep -qw "$c" "$cg/workspaces/cgroup.controllers" 2>/dev/null && printf "+%s\n" "$c" > "$cg/workspaces/cgroup.subtree_control" 2>/dev/null || true
done
printf "200\n" > "$cg/daemon/cpu.weight" 2>/dev/null || true
export PASEO_DAEMON_CGROUP_ROOT="$cg"
export PASEO_WORKSPACE_CGROUP_ROOT="$cg/workspaces"
exec "$@"
