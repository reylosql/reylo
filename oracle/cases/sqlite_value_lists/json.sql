select json_object('status', status, 'live', live, 'tier', coalesce(tier, 'none')) as doc from orgs where status = 'live'
