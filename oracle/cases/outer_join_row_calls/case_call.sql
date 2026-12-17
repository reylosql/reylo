select case when p.fkp is null then 0 else p.fkp end as value from payments p
