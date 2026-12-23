select t.id, m.note from teams t join members m on m.tenant = t.tenant and m.email = N'x' and m.deleted_at is null where t.id = 1
