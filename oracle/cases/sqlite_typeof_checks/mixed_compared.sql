select id from stays where coalesce(ended, began) <= :now or :who in (guest, ref) or :who in (ref, guest) or :at between began and ended
