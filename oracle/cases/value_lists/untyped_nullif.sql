select nullif('ordinary', relkind) as k from pg_class where relname = 'orgs'
