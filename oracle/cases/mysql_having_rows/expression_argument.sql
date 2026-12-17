select max(case when qty > 0 then amt end) as best from sales group by store having count(case when qty > 0 then amt end) > 0
