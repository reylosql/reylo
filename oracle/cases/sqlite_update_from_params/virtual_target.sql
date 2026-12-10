update notes set body = coalesce(m.tag, :fallback) from moves m where notes.rowid = m.account_id and m.amount > :min
