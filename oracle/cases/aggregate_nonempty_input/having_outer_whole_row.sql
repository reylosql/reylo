select c.id, (select max(o.id) from orders o where o.id < 0 having count(c) > 0) as m from customers c group by c.id
