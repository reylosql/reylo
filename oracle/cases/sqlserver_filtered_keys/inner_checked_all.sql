select t.id, m.note from teams t join members m on m.tenant = t.tenant and m.email = N'x' where t.id = 1
