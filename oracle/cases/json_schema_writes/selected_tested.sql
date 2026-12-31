insert into orders (details) select :details from plain where :details ->> 'status' = 'open'
