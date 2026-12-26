with feed as (select 'org' as kind, status from orgs union all select 'note', status from notes) select kind, status from feed where kind = 'note' and status = 'live'
