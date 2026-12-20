select store, sum(amt) as total from sales group by store having count(tax) > 0
