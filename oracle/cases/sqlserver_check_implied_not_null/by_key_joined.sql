select t.name, o.name as org from tokens t join orgs o on o.id = t.org_id where t.kind = 'service' and t.id = 1
