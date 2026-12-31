select array[c.home::known_address, null] as known, array[c.home::billing_address] as billing from customers c where c.id = :id
