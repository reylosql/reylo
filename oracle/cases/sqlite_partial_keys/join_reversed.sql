select m.id, t.id as team from members m join teams t on t.id = m.tenant where m.tenant = 1 and m.email = 'x' and m.deleted_at is null
