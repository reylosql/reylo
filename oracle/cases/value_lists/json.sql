select jsonb_build_object('status', status, 'live', live, 'note', coalesce(tier, 'none')) as doc from orgs where status = 'live'
