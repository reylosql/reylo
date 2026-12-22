select t.name from tokens t full join orgs o on o.id = t.org_id where t.kind = 'service'
