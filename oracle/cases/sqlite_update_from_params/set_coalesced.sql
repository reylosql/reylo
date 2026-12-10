update accounts set name = coalesce(m.tag, :fallback) from moves m where m.account_id = accounts.id returning id, name
