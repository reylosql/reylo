select id, case when priority <= 3 then 'low' else 'high' end as urgency from tasks where priority <= :most order by id
