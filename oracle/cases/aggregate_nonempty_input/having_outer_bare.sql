select c.tier, (select max(o.id) from orders o where o.id < 0 having count(tier) > 0) as m from customers c group by c.tier
