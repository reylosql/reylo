select o.id, m.pid from orders o left join measurements as m(pid, cid, nn) on m.cid = o.customer_id and m.pid > 100 where m.nn is not null
