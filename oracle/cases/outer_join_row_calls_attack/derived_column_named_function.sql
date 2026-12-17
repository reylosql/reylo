select o.id, p.pid from orders o left join (select id as pid, customer_id as cid, 1 as num_nonnulls from people) as p on p.cid = o.customer_id and p.pid > 100 where p.num_nonnulls >= 0
