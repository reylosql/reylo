select jsonb_agg(jsonb_build_object('kind', kind, 'status', status)) as items from (select 'org' as kind, status from orgs union all select 'note', status from notes) x
