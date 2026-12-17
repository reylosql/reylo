with c as (select id from large where v = :v) select c.id from c
