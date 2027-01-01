select u.c from (select id as c, org_id as o from events_1 union all select id, kind from events_2) u where (select count(*) from invoices i where i.org_id = u.o) > 0
