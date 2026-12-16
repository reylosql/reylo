select c.id, array(select max(o.id) from orders o where o.id < 0 having count(c.id) >= 1) as m from customers c group by c.id
