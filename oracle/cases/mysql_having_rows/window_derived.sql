select max(d.w) as best from (select store, sum(qty) over (partition by store) as w from sales) d having count(d.w) > 0
