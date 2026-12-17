select c.id, json_build_object('ids', (select json_agg(o.id) from orders o where o.id < 0 having count(*) filter (where c.tier > -100) > 0)) as j from customers c group by c.id, c.tier
