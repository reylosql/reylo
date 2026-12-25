select json_arrayagg(json_object('kind', kind)) as items from (select 'org' as kind from orgs union all select 'note' from notes) x
