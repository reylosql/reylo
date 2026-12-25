select iif(kind = 'card', json_object('kind', 'card', 'last4', last4), json_object('kind', 'bank', 'last4', null)) as method from payment
