select array(select sum(id) from customers group by tier) as sums
