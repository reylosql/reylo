select sum(count(*)) over (rows between 1 following and 1 following) as w, sum(count(*)) over () as total from customers having count(*) > 0
