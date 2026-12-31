insert into orders (details) select :details::jsonb from plain where :details::jsonb ->> 'status' = 'open'
