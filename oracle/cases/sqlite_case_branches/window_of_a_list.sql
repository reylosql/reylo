select case when status = 'paid' then min(status) over () else 'none' end as least, case when status = 'paid' then json_object('least', min(status) over (), 'own', status) end as built from invoices
