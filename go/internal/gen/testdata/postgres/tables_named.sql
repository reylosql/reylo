select c.relname as name from pg_class c where c.relname = :name and c.relkind = :kind and c.relkind = any(:kinds)
