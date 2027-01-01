update orders set details = :details::jsonb where id = :id and :details::jsonb ->> 'status' = 'open'
