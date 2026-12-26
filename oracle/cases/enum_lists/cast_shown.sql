select es::text as shown, case when es = 'open' then es::text end as one from invoices where es <> 'paid'
