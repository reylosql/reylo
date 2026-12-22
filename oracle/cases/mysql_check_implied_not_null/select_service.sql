select id, name, secret from tokens where org_id = :org_id and kind = 'service'
