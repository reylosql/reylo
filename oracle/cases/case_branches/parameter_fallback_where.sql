select id, lower(note) as shown, jsonb_build_object('note', note) as nested from invoices where (case when status = 'paid' then note else :fallback end) is not null
