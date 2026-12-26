select jsonb_build_object('kind', cs) as checked, jsonb_build_object('kind', es) as labelled, jsonb_agg(es) over () as every from invoices where cs = 'open' and es = 'open'
