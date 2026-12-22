select b.name from tokens a join tokens b on b.org_id = a.org_id where a.kind = 'service'
