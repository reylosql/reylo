-- The CHECK keeps out SQL NULL, so each element is a jsonb value, a JSON null among them, which a
-- cast to a number makes NULL.
select unnest(a) as element from documents
