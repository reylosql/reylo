with feed as (select 'org' as kind, status, id from orgs union all select 'note', status, id from notes) select kind, status, id from feed
