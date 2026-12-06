import type {TokenUsage} from './api.ts'

export function tokenUsageSummary(usage:TokenUsage|null|undefined,context:number|null|undefined,limit?:number|null) {
  return {
    total:usage?.total_tokens ?? null,
    context:context ?? null,
    percent:context!=null && limit!=null && limit>0 ? Math.round(context/limit*100) : null,
    partial:usage?.partial ?? true,
  }
}

export function formatCost(value:{total_usd:number;partial:boolean},locale:string):string {
  const usd=new Intl.NumberFormat(locale,{style:'currency',currency:'USD',maximumFractionDigits:6})
  const floor=0.000001
  if(value.total_usd>0 && value.total_usd<floor) return `<${usd.format(floor)}`
  return `${value.partial?'≥':''}${usd.format(value.total_usd)}`
}
