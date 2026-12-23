select case when kind = 'card' then json_object('kind', 'card', 'last4', last4) else json_object('kind', 'bank', 'iban', iban) end as method from payment
