select t.name, t.secret from tokens t join orgs o on o.id = t.org_id and t.kind = 'service'
