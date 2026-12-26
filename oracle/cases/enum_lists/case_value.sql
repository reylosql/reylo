select case when cs = 'open' then cs end as checked, case when es = 'open' then es end as labelled, case when es = 'open' then es else 'paid' end as mixed from invoices
