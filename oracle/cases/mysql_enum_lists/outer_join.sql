select v.side, case v.side when 'left' then json_object('side', v.side) when 'right' then json_object('side', v.side, 'n', 1) end as built from invoices i left join visits v on v.invoice_id = i.id
