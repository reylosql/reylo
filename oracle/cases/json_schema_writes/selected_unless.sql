insert into orders (details, state) select :details::jsonb, 'new' from plain where not exists (select 1 from lists where id = :id)
