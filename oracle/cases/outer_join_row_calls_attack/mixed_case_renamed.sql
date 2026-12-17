select o.id, m.pid from orders o left join "Mixed" as m(pid, cid, n) on m.cid = o.customer_id and m.pid > 100 where m."Name" is not null
