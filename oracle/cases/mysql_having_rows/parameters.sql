select max(cast(:a as signed)) as best from sales having count(cast(:b as signed)) > 0
