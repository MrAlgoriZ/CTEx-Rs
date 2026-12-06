from ccxt import async_support as ccxt
from ccxt.base.types import ConstructorArgs

from utils.cache import check_cache, exchanges, save_to_cache


# Return supported exchange
async def create_exchange(
    exchange_name: str, user_settings: ConstructorArgs
) -> ccxt.Exchange | None:
    exchange = None
    match exchange_name:
        case "binance":
            if not check_cache(exchange_name, exchanges):
                exchange = ccxt.binance(config=user_settings)
            else:
                exchange = exchanges[exchange_name]
        case "bybit":
            if not check_cache(exchange_name, exchanges):
                exchange = ccxt.bybit(config=user_settings)
            else:
                exchange = exchanges[exchange_name]
        case "mexc":
            if not check_cache(exchange_name, exchanges):
                exchange = ccxt.mexc(config=user_settings)
            else:
                exchange = exchanges[exchange_name]
        case "bitget":
            if not check_cache(exchange_name, exchanges):
                exchange = ccxt.bitget(config=user_settings)
            else:
                exchange = exchanges[exchange_name]
        case "bingx":
            if not check_cache(exchange_name, exchanges):
                exchange = ccxt.bingx(config=user_settings)
            else:
                exchange = exchanges[exchange_name]
        case _:
            return exchange

    save_to_cache(exchange, exchange_name, exchanges)
    return exchange
