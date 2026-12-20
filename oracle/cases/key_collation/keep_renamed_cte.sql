with comparisons(plain, folded) as (select d as v, c as v from ci_tab where id = 1)
select u.id from comparisons t(first_value) join u on u.code = t.first_value
