-- Two columns of one name under a column list, the second a DOUBLE.
select l.id from (select i.v as v, i.v + 0e0 as v from large i where i.id = 1) as d(exact_v, rough_v) join large l on l.v = d.rough_v
