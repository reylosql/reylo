select case when kind = 'card' then jsonb_build_object('kind', 'card', 'last4', last4) else jsonb_build_object('kind', 'bank', 'iban', iban) end as method from payment
