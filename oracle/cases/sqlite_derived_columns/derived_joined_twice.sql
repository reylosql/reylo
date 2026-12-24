with c as (select id, grp as v from invoices where grp is not null) select x.v as left_v, y.v as right_v from c x left join c y on y.id = x.id + 1
