select id from bookings where room = :room and guest = :guest and status in ('held', 'paid', 'gone')
