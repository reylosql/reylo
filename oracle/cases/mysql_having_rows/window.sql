select id, max(amt) over (partition by store) as best from sales group by id having count(amt) > 0
