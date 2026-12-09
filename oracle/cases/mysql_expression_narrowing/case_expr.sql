select case when n > 0 then a else b end as x from docs where case when n > 0 then a else b end like 'a%'
