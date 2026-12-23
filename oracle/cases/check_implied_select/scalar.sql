select (select t.name from tokens t where t.kind = 'service' and t.org_id = o.id limit 1) as n from orgs o
