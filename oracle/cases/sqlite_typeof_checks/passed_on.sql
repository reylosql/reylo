select max(id) as last, coalesce(parent, id) as root, min(run_at) as first from jobs
