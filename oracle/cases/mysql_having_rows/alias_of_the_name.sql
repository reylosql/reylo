select max(tax) as amt, sum(amt) as total from sales group by store having count(amt) > 0
