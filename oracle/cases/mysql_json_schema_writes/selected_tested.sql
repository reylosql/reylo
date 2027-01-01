insert into orders (details) select :details from plain where json_extract(:details, '$.status') = 'open'
