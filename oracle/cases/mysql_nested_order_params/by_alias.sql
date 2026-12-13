select (select 1 from (select date(:q) as c2, :p as c3 from t0 order by c3, 1) d limit 1) as n
