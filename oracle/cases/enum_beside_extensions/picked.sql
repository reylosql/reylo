select max(es) as last, max(en::text) as text, count(*) as n from invoices where es in ('open', 'paid')
