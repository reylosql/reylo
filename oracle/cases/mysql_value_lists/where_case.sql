select kind from (select 'Org' as kind from orgs union all select 'note' from notes) x where kind = 'org'
