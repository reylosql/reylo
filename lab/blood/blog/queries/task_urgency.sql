select case when priority > 3 then 'high' else 'low' end as urgency from tasks where id = :id
