select o.id, v.column1 as n from orders o left join (values (1, 2), (3, 4)) as v on v.column1 = o.customer_id + 100 where v.num_nonnulls >= 0
