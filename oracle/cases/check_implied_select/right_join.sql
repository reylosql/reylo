select t.name from tokens t right join orgs o on o.id = t.org_id and t.kind = 'service'
