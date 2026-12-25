select id from bookings where room = :room and guest = :guest and status = any (array['held', 'paid'])
