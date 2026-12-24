select m.id, t.id as team from members m left join teams t on t.id = m.tenant and m.deleted_at is null where m.tenant = 1 and m.email = N'x'
