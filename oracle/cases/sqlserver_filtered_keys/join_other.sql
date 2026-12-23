select t.id, m.id as member from teams t join members m on m.tenant = t.tenant and t.deleted_at is null where t.id = 1 and m.email = N'x'
