select o.id, json_build_object('pid', p.pid) as j from orders o left join people as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 where p.display_name is not null
