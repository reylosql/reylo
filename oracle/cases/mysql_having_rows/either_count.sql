select store, sum(amt) as total, max(tax) as best from sales group by store having count(amt) > 0 or count(tax) > 0
