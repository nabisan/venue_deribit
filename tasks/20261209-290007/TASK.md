# Move to venue_ws

- STATUS: OPEN
- PRIORITY: 50
- TAGS:

venue_deribit pins venue fac6b5c and keeps its own websocket Conn. Move to the
current venue and venue_ws so Link::Down carries the close code and reason.
