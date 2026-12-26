select 'ordinary' as k except select relkind from pg_class where relname = 'missing'
