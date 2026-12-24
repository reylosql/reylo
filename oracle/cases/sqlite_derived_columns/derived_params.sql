with c as (select coalesce(:p, grp) as v from invoices) select x.v as left_v, y.v as right_v from c x join c y on x.v = y.v
