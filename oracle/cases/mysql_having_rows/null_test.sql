select store, max(amt) as best from sales group by store having max(amt) is null or count(tax) > 0
