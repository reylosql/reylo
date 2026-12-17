select store, sum(amt) as total, min(qty) as lo, max(tax) as best from sales group by store having (count(amt) >= 1 and min(qty) > 0) or (max(amt) < 4 and min(tax) < 7)
