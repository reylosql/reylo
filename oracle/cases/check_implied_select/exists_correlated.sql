select o.name from orgs o where exists (select 1 from tokens t where t.kind = 'service')
