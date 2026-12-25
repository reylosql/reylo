select case kind when 'card' then jsonb_build_object('kind', 'card', 'last4', last4, 'iban', null) else jsonb_build_object('kind', 'bank', 'last4', null, 'iban', iban) end as method from payment
